//! KiCad 10 IPC API client using NNG + Protocol Buffers.
//!
//! KiCad 10 exposes an IPC API over NNG (nanomsg-next-gen) using protobuf messages.
//! The transport is NNG req/rep over IPC (Unix sockets / Windows named pipes).
//!
//! Socket path: set by KICAD_API_SOCKET env var when KiCAD launches a plugin,
//! or can be manually specified.
//!
//! Protocol: ApiRequest envelope containing a google.protobuf.Any body → ApiResponse.

use crate::gen::kiapi;
use crate::types::*;
use anyhow::{Context, Result};
use copperpour_sexp::paths::display_path;
use copperpour_sexp::title_block::TitleBlock;
// NNG SetOpt trait is brought in scope automatically by the nng crate's prelude
use prost::Message;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

mod footprint_edit;
mod footprint_pads;
mod teardrops;
mod text_edit;
pub use footprint_pads::FootprintEditTargetError;
pub use teardrops::{
    diff_nodes, legacy_teardrops_in_board_text, supports_teardrop_settings,
    teardrop_targets_from_items, IpcTeardropApplied, IpcTeardropApplyOutcome, IpcTeardropEdit,
    IpcTeardropRefusal, IpcTeardropSettings, IpcTeardropTarget, IpcTeardropTargetKind,
    IpcTeardropZone, TeardropReadError, DIFF_NODES_LIMIT, TEARDROP_SETTINGS_MIN_KICAD_VERSION,
};
pub use text_edit::TextTargetError;

/// How long the per-layer name lookups behind `get_enabled_layers_with_names_in`
/// may wait on KiCad in total. One socket and one round trip each, and up to
/// 32 enabled layers: at the default receive timeout, a KiCad that wedges
/// mid-loop would hold a read for a quarter of an hour. The names are
/// cosmetic, so the budget stops the loop and the canonical names stand.
///
/// The budget is a wall-clock bound on the waiting, not just on when the last
/// lookup may start: each lookup is sent with whatever is left of it as its own
/// receive timeout, so the one that runs out of budget gives up at the deadline
/// instead of falling back on [`COMMAND_RECV_TIMEOUT`].
const LAYER_NAME_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a command waits for KiCad's reply when the caller has no deadline
/// of its own. Long enough for slow board operations like a zone refill.
const COMMAND_RECV_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long `SaveDocument` waits for KiCad's reply. KiCad answers a save
/// only once the file is written: on a local disk a board of 1,125 footprints
/// (85 MB) took 3.9 s on KiCad 10.0.8, but a save of an 855-footprint board to
/// a shared workspace outlasted [`COMMAND_RECV_TIMEOUT`] while the file was
/// written. Past this bound the reply counts as lost, and the save's outcome
/// is unknown.
const SAVE_DOCUMENT_RECV_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const _: () = assert!(SAVE_DOCUMENT_RECV_TIMEOUT.as_secs() > COMMAND_RECV_TIMEOUT.as_secs());

/// How long a command waits to hand its request to the transport. The socket
/// is already dialed by then, so this only bounds a send queue that will not
/// drain.
const COMMAND_SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Converts KiCAD nanometers to millimeters.
fn nm_to_mm(nm: i64) -> f64 {
    nm as f64 / 1_000_000.0
}

fn pad_type_name(value: i32) -> Option<String> {
    use kiapi::board::types::PadType;
    match PadType::try_from(value).ok()? {
        PadType::PtPth => Some("thru_hole".to_string()),
        PadType::PtSmd => Some("smd".to_string()),
        PadType::PtEdgeConnector => Some("edge_connector".to_string()),
        PadType::PtNpth => Some("np_thru_hole".to_string()),
        PadType::PtUnknown => None,
    }
}

fn pad_shape_name(value: i32) -> Option<String> {
    use kiapi::board::types::PadStackShape;
    match PadStackShape::try_from(value).ok()? {
        PadStackShape::PssCircle => Some("circle".to_string()),
        PadStackShape::PssRectangle => Some("rect".to_string()),
        PadStackShape::PssOval => Some("oval".to_string()),
        PadStackShape::PssTrapezoid => Some("trapezoid".to_string()),
        PadStackShape::PssRoundrect => Some("roundrect".to_string()),
        PadStackShape::PssChamferedrect => Some("chamfered_rect".to_string()),
        PadStackShape::PssCustom => Some("custom".to_string()),
        PadStackShape::PssUnknown => None,
    }
}

fn drill_shape_name(value: i32) -> Option<String> {
    use kiapi::board::types::DrillShape;
    match DrillShape::try_from(value).ok()? {
        DrillShape::DsCircle => Some("circle".to_string()),
        DrillShape::DsOblong => Some("oval".to_string()),
        DrillShape::DsUndefined | DrillShape::DsUnknown => None,
    }
}

fn optional_point_in_mm(point: Option<kiapi::common::types::Vector2>) -> Option<IpcVector2> {
    point.map(point_in_mm)
}

struct PadGeometry {
    rotation_deg: Option<f64>,
    shape: Option<String>,
    size: Option<IpcVector2>,
    drill: Option<IpcPadDrill>,
    copper_layers: Vec<IpcPadLayerGeometry>,
}

/// The pad's shape offset from its copper layers, when every layer carries
/// the same one: KiCad keeps one offset for the whole pad and writes it into
/// each copper-layer entry of the pad-stack message, so the drill object can
/// report it.
fn drill_offset_from_layers(layers: &[kiapi::board::types::PadStackLayer]) -> Option<IpcVector2> {
    let first = layers.first()?.offset;
    if layers.iter().any(|layer| layer.offset != first) {
        return None;
    }
    offset_in_mm(first)
}

/// The layer's shape offset in millimetres. KiCad's pad-stack serializer
/// packs an absent offset as `{0, 0}` on every copper layer, so a zero
/// offset reports as null, the same shape a saved read gives a pad whose
/// file names no offset.
fn offset_in_mm(point: Option<kiapi::common::types::Vector2>) -> Option<IpcVector2> {
    let point = optional_point_in_mm(point)?;
    if point.x == 0.0 && point.y == 0.0 {
        return None;
    }
    Some(point)
}

fn pad_geometry(pad: &kiapi::board::types::Pad) -> PadGeometry {
    let Some(stack) = pad.pad_stack.as_ref() else {
        return PadGeometry {
            rotation_deg: None,
            shape: None,
            size: None,
            drill: None,
            copper_layers: Vec::new(),
        };
    };
    let copper_layers: Vec<_> = stack
        .copper_layers
        .iter()
        .map(|layer| IpcPadLayerGeometry {
            layer: layer_enum_to_name(layer.layer).to_string(),
            shape: pad_shape_name(layer.shape),
            size: optional_point_in_mm(layer.size),
            offset: offset_in_mm(layer.offset),
            corner_rounding_ratio: (layer.corner_rounding_ratio != 0.0)
                .then_some(layer.corner_rounding_ratio),
            chamfer_ratio: (layer.chamfer_ratio != 0.0).then_some(layer.chamfer_ratio),
        })
        .collect();
    let shape = copper_layers.first().and_then(|layer| layer.shape.clone());
    let size = copper_layers.first().and_then(|layer| layer.size.clone());
    let drill = stack.drill.as_ref().map(|drill| IpcPadDrill {
        shape: drill_shape_name(drill.shape),
        size: optional_point_in_mm(drill.diameter),
        start_layer: (drill.start_layer != 0)
            .then(|| layer_enum_to_name(drill.start_layer).to_string()),
        end_layer: (drill.end_layer != 0).then(|| layer_enum_to_name(drill.end_layer).to_string()),
        // KiCad's pad-stack message keeps the pad's shape offset on the
        // copper geometry and carries none on the drill object. When every
        // copper layer carries the same offset, report it here too, so a
        // live read and a saved read name the same fact the same way.
        offset: drill_offset_from_layers(&stack.copper_layers),
    });
    PadGeometry {
        rotation_deg: stack.angle.as_ref().map(|angle| angle.value_degrees),
        shape,
        size,
        drill,
        copper_layers,
    }
}

/// Map a BoardLayer enum integer back to a KiCAD layer name string.
fn layer_enum_to_name(layer: i32) -> &'static str {
    kiapi::board::types::BoardLayer::try_from(layer)
        .ok()
        .and_then(crate::builders::layer_name)
        .unwrap_or("Unknown")
}

/// A placed footprint's anchor in board nanometres, and its orientation in
/// degrees.
///
/// KiCad keeps a footprint's children in absolute board coordinates, so this
/// is the frame that turns them back into the footprint-local numbers a
/// `.kicad_mod` shows, and back again.
fn footprint_frame(fp: &kiapi::board::types::FootprintInstance) -> ((i64, i64), f64) {
    let pos = fp.position.unwrap_or_default();
    let angle = fp
        .orientation
        .as_ref()
        .map(|a| a.value_degrees)
        .unwrap_or(0.0);
    ((pos.x_nm, pos.y_nm), angle)
}

/// The shape family of a graphic geometry, named as the tool schemas name it.
fn geometry_kind(geometry: &kiapi::common::types::graphic_shape::Geometry) -> &'static str {
    use kiapi::common::types::graphic_shape::Geometry;
    match geometry {
        Geometry::Segment(_) => "segment",
        Geometry::Rectangle(_) => "rectangle",
        Geometry::Arc(_) => "arc",
        Geometry::Circle(_) => "circle",
        Geometry::Polygon(_) => "polygon",
        Geometry::Bezier(_) => "bezier",
    }
}

/// How many outlines a polygon's `PolySet` carries and how many holes across
/// them. `(0, 0)` for any other geometry.
///
/// `geometry_points` reports the first outline only, and the edit path rebuilds
/// the shape from a single outline — so a footprint carrying a cutout would read
/// back looking correct and be flattened on the next write. Counting them is
/// what lets both ends say so.
fn polygon_extent(geometry: &kiapi::common::types::graphic_shape::Geometry) -> (usize, usize) {
    use kiapi::common::types::graphic_shape::Geometry;
    match geometry {
        Geometry::Polygon(ps) => (
            ps.polygons.len(),
            ps.polygons.iter().map(|p| p.holes.len()).sum(),
        ),
        _ => (0, 0),
    }
}

/// Refuse or rewrite `shape`'s outline, returning the kind it was.
///
/// Split out of [`KiCadIpcClient::set_footprint_graphic_points`] so the refusals
/// can be tested. They previously sat inside the loop that walks a live
/// footprint's items, so reaching any of them needed a running KiCad — which
/// meant the only guarantee that a bad request writes nothing was that nobody
/// had tried it. That is the shape #117 shipped in: an outbound message that
/// encodes cleanly and is semantically wrong.
///
/// Every refusal happens before any mutation, so a caller that gets an `Err`
/// here has an untouched shape and the caller sends no `UpdateItems`.
fn replace_polygon_outline(
    shape: &mut kiapi::board::types::BoardGraphicShape,
    reference: &str,
    uuid: &str,
    points_mm: &[(f64, f64)],
    anchor: (i64, i64),
    to_board: &crate::transform::Xform,
) -> Result<&'static str> {
    let kind = shape
        .shape
        .as_ref()
        .and_then(|s| s.geometry.as_ref())
        .map(geometry_kind)
        .unwrap_or("unknown");
    if kind != "polygon" {
        anyhow::bail!(
            "graphic '{}' on '{}' is a {}; only polygons take a vertex list",
            uuid,
            reference,
            kind
        );
    }
    if points_mm.len() < 3 {
        anyhow::bail!("a polygon needs at least 3 points, got {}", points_mm.len());
    }
    // The rebuild below emits one outline with no holes. Rejecting a shape that
    // carries more is the difference between refusing the edit and silently
    // deleting a cutout the caller never mentioned.
    let (outlines, holes) = shape
        .shape
        .as_ref()
        .and_then(|s| s.geometry.as_ref())
        .map(polygon_extent)
        .unwrap_or((0, 0));
    if outlines > 1 || holes > 0 {
        anyhow::bail!(
            "polygon '{}' on '{}' carries {} outline(s) and {} hole(s); this tool \
             replaces a single outline and would discard the rest, so it will not \
             write it — edit this one in KiCad",
            uuid,
            reference,
            outlines,
            holes
        );
    }

    let nodes: Vec<_> = points_mm
        .iter()
        .map(|&(x, y)| {
            let (rx, ry) =
                to_board.point(crate::builders::mm_to_nm(x), crate::builders::mm_to_nm(y));
            kiapi::common::types::PolyLineNode {
                geometry: Some(kiapi::common::types::poly_line_node::Geometry::Point(
                    kiapi::common::types::Vector2 {
                        x_nm: anchor.0 + rx,
                        y_nm: anchor.1 + ry,
                    },
                )),
            }
        })
        .collect();
    // An outline whose last point repeats its first goes out open so KiCad
    // keeps that point, as `builders::board_polygon` sends one (#949).
    let closed = nodes.first() != nodes.last();

    if let Some(s) = shape.shape.as_mut() {
        s.geometry = Some(kiapi::common::types::graphic_shape::Geometry::Polygon(
            kiapi::common::types::PolySet {
                polygons: vec![kiapi::common::types::PolygonWithHoles {
                    outline: Some(kiapi::common::types::PolyLine { nodes, closed }),
                    holes: vec![],
                }],
            },
        ));
    }
    Ok(kind)
}

/// Apply [`crate::builders::open_repeated_closing_points`] to each footprint
/// among `items`, re-encoding only the footprints it changes, so every other
/// item and every footprint without such an outline goes out byte for byte as
/// the caller packed it.
fn keep_repeated_closing_points(items: &mut [prost_types::Any]) {
    for item in items
        .iter_mut()
        .filter(|item| crate::builders::any_is(item, "kiapi.board.types.FootprintInstance"))
    {
        let Ok(mut footprint) =
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
        else {
            continue;
        };
        if crate::builders::open_repeated_closing_points(&mut footprint) {
            item.value = footprint.encode_to_vec();
        }
    }
}

/// The defining vertices of a graphic geometry, in absolute board nanometres.
fn geometry_points(geometry: &kiapi::common::types::graphic_shape::Geometry) -> Vec<(i64, i64)> {
    use kiapi::common::types::graphic_shape::Geometry;
    // An absent vertex yields nothing rather than the origin. Substituting
    // (0, 0) would report a shape that looks well-formed and is silently in the
    // wrong place; a short list is visibly wrong at the point of use.
    let pt = |v: &Option<kiapi::common::types::Vector2>| v.map(|p| (p.x_nm, p.y_nm));
    let pts = |vs: [&Option<kiapi::common::types::Vector2>; 4], n: usize| {
        vs[..n].iter().filter_map(|v| pt(v)).collect::<Vec<_>>()
    };
    let none = &None;
    match geometry {
        Geometry::Segment(s) => pts([&s.start, &s.end, none, none], 2),
        Geometry::Rectangle(r) => pts([&r.top_left, &r.bottom_right, none, none], 2),
        Geometry::Arc(a) => pts([&a.start, &a.mid, &a.end, none], 3),
        Geometry::Circle(c) => pts([&c.center, &c.radius_point, none, none], 2),
        Geometry::Bezier(b) => pts([&b.start, &b.control1, &b.control2, &b.end], 4),
        Geometry::Polygon(ps) => ps
            .polygons
            .first()
            .and_then(|p| p.outline.as_ref())
            .map(|o| {
                o.nodes
                    .iter()
                    .filter_map(|n| match n.geometry.as_ref() {
                        Some(kiapi::common::types::poly_line_node::Geometry::Point(p)) => {
                            Some((p.x_nm, p.y_nm))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Wrap a protobuf message into a prost_types::Any with the correct type_url.
fn pack_any<M: Message>(msg: &M, type_name: &str) -> prost_types::Any {
    let mut buf = Vec::new();
    msg.encode(&mut buf).expect("protobuf encode failed");
    prost_types::Any {
        type_url: format!("type.googleapis.com/{}", type_name),
        value: buf,
    }
}

/// Decode a prost_types::Any into a specific protobuf message type.
fn unpack_any<M: Message + Default>(any: &prost_types::Any) -> Result<M> {
    M::decode(any.value.as_slice()).context("Failed to decode protobuf Any body")
}

/// A `BoardStackup` as the crate's own types.
///
/// Field for field what KiCad 10.0.6's `BOARD_STACKUP::Serialize` fills: a
/// copper layer's material is always "copper"; a dielectric's materials, εr and
/// loss tangents are per sub-layer; a solder mask carries its own εr and loss
/// tangent; a color is present only when the board specifies one.
fn stackup_from_proto(stackup: &kiapi::board::BoardStackup) -> IpcBoardStackup {
    use kiapi::board::board_stackup_layer::Details;
    use kiapi::board::{BoardEdgeConnectorType, BoardStackupDielectricType, BoardStackupLayerType};

    let nm = |d: &Option<kiapi::common::types::Distance>| d.as_ref().map_or(0, |d| d.value_nm);
    let hex = |c: &kiapi::common::types::Color| {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            byte(c.r),
            byte(c.g),
            byte(c.b),
            byte(c.a)
        )
    };

    let layers = stackup
        .layers
        .iter()
        .map(|layer| {
            let kind = match BoardStackupLayerType::try_from(layer.r#type) {
                Ok(BoardStackupLayerType::BsltCopper) => "copper",
                Ok(BoardStackupLayerType::BsltDielectric) => "dielectric",
                Ok(BoardStackupLayerType::BsltSoldermask) => "soldermask",
                Ok(BoardStackupLayerType::BsltSilkscreen) => "silkscreen",
                Ok(BoardStackupLayerType::BsltSolderpaste) => "solderpaste",
                _ => "undefined",
            };
            // A dielectric has no board layer; KiCad sends BL_UNDEFINED for it.
            let board_layer = kiapi::board::types::BoardLayer::try_from(layer.layer)
                .ok()
                .and_then(crate::builders::layer_name)
                .map(str::to_string);
            let mut out = IpcStackupLayer {
                layer: board_layer,
                user_name: Some(layer.user_name.clone()).filter(|n| !n.is_empty()),
                kind: kind.to_string(),
                enabled: layer.enabled,
                thickness_nm: nm(&layer.thickness),
                material: layer.material_name.clone(),
                color: layer.color.as_ref().map(hex),
                dielectric_type: None,
                dielectric: Vec::new(),
                epsilon_r: None,
                loss_tangent: None,
            };
            match &layer.details {
                Some(Details::Dielectric(dielectric)) => {
                    out.dielectric_type = Some(
                        match BoardStackupDielectricType::try_from(dielectric.r#type) {
                            Ok(BoardStackupDielectricType::BsdtCore) => "core",
                            Ok(BoardStackupDielectricType::BsdtPrepreg) => "prepreg",
                            Ok(BoardStackupDielectricType::BsdtNone) => "none",
                            _ => "unknown",
                        }
                        .to_string(),
                    );
                    out.dielectric = dielectric
                        .layer
                        .iter()
                        .map(|sub| IpcStackupDielectric {
                            thickness_nm: nm(&sub.thickness),
                            material: sub.material_name.clone(),
                            epsilon_r: sub.epsilon_r,
                            loss_tangent: sub.loss_tangent,
                            thickness_locked: sub.thickness_locked,
                        })
                        .collect();
                }
                Some(Details::Soldermask(mask)) => {
                    out.material = mask.material_name.clone();
                    out.epsilon_r = Some(mask.epsilon_r);
                    out.loss_tangent = Some(mask.loss_tangent);
                    out.thickness_nm = nm(&mask.thickness);
                }
                Some(Details::Silkscreen(silk)) => out.material = silk.material_name.clone(),
                None => {}
            }
            out
        })
        .collect();

    let edge = stackup.edge.as_ref();
    IpcBoardStackup {
        finish: stackup
            .finish
            .as_ref()
            .map(|f| f.type_name.clone())
            .unwrap_or_default(),
        impedance_controlled: stackup.impedance.as_ref().is_some_and(|i| i.is_controlled),
        edge_connector: match edge
            .and_then(|e| e.connector.as_ref())
            .map(|c| BoardEdgeConnectorType::try_from(c.r#type))
        {
            Some(Ok(BoardEdgeConnectorType::BectNone)) => "none",
            Some(Ok(BoardEdgeConnectorType::BectPlain)) => "plain",
            Some(Ok(BoardEdgeConnectorType::BectBeveled)) => "beveled",
            _ => "unknown",
        }
        .to_string(),
        has_edge_plating: edge
            .and_then(|e| e.plating.as_ref())
            .is_some_and(|p| p.has_edge_plating),
        layers,
    }
}

/// Decode an item only when it carries `type_name`. protobuf decoding is
/// lenient — a `BoardText` body decodes as a `BoardGraphicShape` without
/// error, yielding an item with no geometry and an empty UUID — so the
/// type_url is what says which message this is.
fn decode_as<M: Message + Default>(item: &prost_types::Any, type_name: &str) -> Option<M> {
    if !item.type_url.ends_with(type_name) {
        return None;
    }
    M::decode(item.value.as_slice()).ok()
}

/// A KIID's textual value, or `""` when KiCad sent an item without one.
fn kiid_value(id: Option<kiapi::common::types::Kiid>) -> String {
    id.map(|id| id.value).unwrap_or_default()
}

fn point_in_mm(point: kiapi::common::types::Vector2) -> IpcVector2 {
    IpcVector2 {
        x: nm_to_mm(point.x_nm),
        y: nm_to_mm(point.y_nm),
    }
}

/// The normalized kind name and first defining point of a graphic shape.
fn shape_kind_and_origin(
    shape: Option<&kiapi::common::types::GraphicShape>,
) -> (&'static str, Option<IpcVector2>) {
    use kiapi::common::types::graphic_shape::Geometry;
    use kiapi::common::types::poly_line_node::Geometry as NodeGeometry;

    let Some(geometry) = shape.and_then(|s| s.geometry.as_ref()) else {
        return ("shape", None);
    };
    match geometry {
        Geometry::Segment(segment) => ("line", segment.start.map(point_in_mm)),
        Geometry::Rectangle(rectangle) => ("rect", rectangle.top_left.map(point_in_mm)),
        Geometry::Arc(arc) => ("arc", arc.start.map(point_in_mm)),
        Geometry::Circle(circle) => ("circle", circle.center.map(point_in_mm)),
        Geometry::Polygon(polygon) => (
            "poly",
            polygon
                .polygons
                .first()
                .and_then(|p| p.outline.as_ref())
                .and_then(|outline| outline.nodes.first())
                .and_then(|node| match node.geometry.as_ref() {
                    Some(NodeGeometry::Point(point)) => Some(point_in_mm(*point)),
                    Some(NodeGeometry::Arc(arc)) => arc.start.map(point_in_mm),
                    None => None,
                }),
        ),
        Geometry::Bezier(bezier) => ("curve", bezier.start.map(point_in_mm)),
    }
}

fn unpack_required<M: Message + Default>(
    response: Option<prost_types::Any>,
    command_name: &str,
) -> Result<M> {
    let response =
        response.with_context(|| format!("KiCad returned no {command_name} response payload"))?;
    unpack_any(&response)
}

fn unpack_typed<M: Message + Default>(
    response: Option<prost_types::Any>,
    command: &str,
    expected: &str,
) -> Result<M> {
    let response =
        response.with_context(|| format!("KiCad returned no {command} response payload"))?;
    anyhow::ensure!(
        crate::builders::any_is(&response, expected),
        "unexpected {command} response type {}",
        response.type_url
    );
    unpack_any(&response)
}

/// A read-only health probe received an absent or incompatible typed payload.
#[derive(Debug, thiserror::Error)]
#[error("KiCad returned incompatible health probe evidence")]
pub struct HealthProbePayloadError;

fn unpack_health_response<M: Message + Default>(
    reply: Option<prost_types::Any>,
    command: &str,
    expected: &str,
    deadline: Option<std::time::Instant>,
) -> Result<M> {
    if deadline.is_some() {
        unpack_typed(reply, command, expected).context(HealthProbePayloadError)
    } else {
        unpack_required(reply, command)
    }
}

/// What one per-item result of `CreateItems` says: KiCad's status code, and
/// whether the item counts as created.
///
/// `created_items` is documented as the status of each item *to be* created:
/// a rejected item still occupies a result slot (with e.g.
/// `ISC_INVALID_DATA` and no item attached). Only `ISC_OK` counts, or a
/// status left at the protobuf default while an item came back, since proto3
/// cannot distinguish "unset" from an explicit `ISC_UNKNOWN`. (Outcome
/// semantics follow emolitor's PR #66.)
fn creation_outcome(
    result: &kiapi::common::commands::ItemCreationResult,
) -> (kiapi::common::commands::ItemStatusCode, bool) {
    use kiapi::common::commands::ItemStatusCode;
    let code = result
        .status
        .as_ref()
        .map(|status| status.code())
        .unwrap_or(ItemStatusCode::IscUnknown);
    let created = match code {
        ItemStatusCode::IscOk => true,
        // A defaulted status is only evidence of success when the created
        // item itself came back alongside it.
        ItemStatusCode::IscUnknown => result.item.is_some(),
        _ => false,
    };
    (code, created)
}

/// One per-item answer of KiCad's `CreateItems`, in request order
/// ([`KiCadIpcClient::create_items_in_reporting`]).
#[derive(Debug, Clone, PartialEq)]
pub struct IpcItemCreation {
    /// KiCad's per-item status, by its protobuf name (`ISC_OK`,
    /// `ISC_INVALID_DATA`, …).
    pub status: String,
    /// KiCad's reason when it refused the item; empty otherwise.
    pub error_message: String,
    /// Whether KiCad created the item, by the rule of `creation_outcome`.
    pub created: bool,
    /// The item as KiCad created it, carrying the KIID it assigned. KiCad
    /// serializes it before the commit is pushed, so its other fields echo
    /// the request: the net in it is the one asked for, not necessarily the
    /// one KiCad stores (recorded on KiCad 10.0.8 for #95).
    pub item: Option<prost_types::Any>,
}

/// KiCad's refusal of a `GetItemsById` that resolves none of its IDs:
/// `AS_BAD_REQUEST` with this text, not an empty list (KiCad 10.0.8,
/// recorded for #95). [`KiCadIpcClient::get_items_by_id_in`] reads it as
/// "none of these items exist"; no other refusal is.
pub const GET_ITEMS_BY_ID_NONE_FOUND: &str = "none of the requested IDs were found or valid";

#[derive(Debug)]
struct ItemStatusError {
    code_name: Option<&'static str>,
    message: String,
}

impl std::fmt::Display for ItemStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ItemStatusError {}

fn ensure_item_request_ok(status: i32, operation: &str) -> Result<()> {
    use kiapi::common::types::ItemRequestStatus;
    match ItemRequestStatus::try_from(status) {
        Ok(ItemRequestStatus::IrsOk) => Ok(()),
        Ok(ItemRequestStatus::IrsUnknown) | Err(_) => Err(ItemStatusError {
            code_name: None,
            message: format!("KiCad {operation} request failed with IRS_UNKNOWN"),
        }
        .into()),
        Ok(status) => Err(ItemStatusError {
            code_name: Some(status.as_str_name()),
            message: format!(
                "KiCad {operation} request failed with {}",
                status.as_str_name()
            ),
        }
        .into()),
    }
}

/// Marker error carried (via anyhow's error chain) by every failure where no
/// request completed a round-trip with a live KiCad: no socket path
/// configured, or the NNG dial/send failed.
///
/// Callers must classify with [`IpcFailure::from_error`], never by matching
/// error text. Why the request never arrived is read with
/// [`unreachable_reason`]; the marker itself stays a constructible unit
/// struct, so code that builds one keeps compiling and keeps classifying as
/// unreachable.
#[derive(Debug)]
pub struct TransportUnreachable;

/// The context layer that states an unreachable failure's message and records
/// its classified reason, placed directly above [`TransportUnreachable`].
///
/// Its `Display` is the message alone, so an error chain renders exactly as it
/// did when the context was a plain string.
#[derive(Debug)]
struct UnreachableDetail {
    reason: UnreachableReason,
    message: String,
    candidates: Vec<String>,
}

impl std::fmt::Display for UnreachableDetail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// The refusal of a client built by [`KiCadIpcClient::ambiguous`].
pub fn ambiguous_endpoint_message(candidates: &[String]) -> String {
    format!(
        "KiCAD IPC socket path not configured: more than one KiCad socket qualifies and \
         not exactly one answered, so none was picked: {}. Set ipc_address to the one \
         KiCad lists under Preferences > Plugins ('Enable KiCad API'), or quit the extra \
         KiCad. See https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
        candidates
            .iter()
            .map(|candidate| crate::redact_endpoint(candidate))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The error for a request that never reached KiCad, carrying `reason`.
fn unreachable_error(reason: UnreachableReason, message: impl Into<String>) -> anyhow::Error {
    unreachable_error_with_candidates(reason, message, Vec::new())
}

fn unreachable_error_with_candidates(
    reason: UnreachableReason,
    message: impl Into<String>,
    candidates: Vec<String>,
) -> anyhow::Error {
    anyhow::Error::new(TransportUnreachable).context(UnreachableDetail {
        reason,
        message: message.into(),
        candidates,
    })
}

/// Why a request never reached KiCad.
///
/// Every variant needs a different fix, which is why they are kept apart:
/// before #532 each of them surfaced only as `ipc_responsive: false`, and a
/// user whose KiCad was listening could not tell that from one that was not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreachableReason {
    /// No endpoint address was configured or discovered.
    NotConfigured,
    /// Nothing is listening at the address: KiCad is closed, its API is
    /// disabled, or the address was left behind by a closed session.
    NoListener,
    /// The operating system refused this account access to the endpoint.
    /// That proves an authorization refusal, not who owns the endpoint. The
    /// likely causes are an endpoint created by a different account — KiCad as
    /// the desktop user while a sandboxed client runs Copperpour as another — or
    /// a restrictive ACL.
    AccessDenied,
    /// A listener accepted the connection but did not complete NNG's
    /// handshake: it closed the connection, sent something that is not NNG,
    /// or stayed silent past NNG's 10-second negotiation limit. Whatever holds
    /// the address is probably not KiCad's API server (#531).
    HandshakeFailed,
    /// Any other dial or send failure.
    TransportError,
}

impl UnreachableReason {
    /// Classify the error NNG returned from a synchronous dial.
    ///
    /// Measured on Windows against named pipes: no pipe gives
    /// `ConnectionRefused`, a pipe whose security descriptor grants this
    /// account only read access gives `PermissionDenied`, a listener that
    /// closes gives `Closed`, and one that never negotiates gives `TimedOut`
    /// after 10 s. NNG's POSIX dialer maps `ENOENT` to `ECONNREFUSED` and
    /// `EACCES` to `EPERM`, so Unix sockets land on the same variants.
    /// Its POSIX table has no `ENOTCONN`, which macOS can return when the
    /// listener closes first, so that raw errno is a closed peer too, as
    /// NNG's Windows table makes `WSAENOTCONN` (#711).
    pub fn from_dial_error(error: nng::Error) -> Self {
        match error {
            nng::Error::ConnectionRefused | nng::Error::EntryNotFound => Self::NoListener,
            nng::Error::PermissionDenied => Self::AccessDenied,
            nng::Error::TimedOut
            | nng::Error::Closed
            | nng::Error::ConnectionShutdown
            | nng::Error::ConnectionReset
            | nng::Error::ConnectionAborted
            | nng::Error::Protocol => Self::HandshakeFailed,
            #[cfg(unix)]
            nng::Error::SystemErr(errno) if errno == libc::ENOTCONN as u32 => Self::HandshakeFailed,
            _ => Self::TransportError,
        }
    }

    /// The stable machine-readable name reported in tool responses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::NoListener => "no_listener",
            Self::AccessDenied => "access_denied",
            Self::HandshakeFailed => "handshake_failed",
            Self::TransportError => "transport_error",
        }
    }

    /// What the failure means for the user.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::NotConfigured => "No KiCad IPC address is configured.",
            Self::NoListener => {
                "Nothing is listening there: KiCad may be closed, its API disabled \
                 (Preferences > Plugins > 'Enable KiCad API', or KiCad > Preferences on macOS; \
                 api.enable_server in kicad_common.json, which KiCad's first-run wizard can \
                 reset to false), or this address left behind by a closed session."
            }
            Self::AccessDenied => {
                "The operating system refused this account access to the endpoint. Likely \
                 causes: the endpoint was created by a different account, as when a sandboxed \
                 AI client (for example Codex on Windows) runs Copperpour as a separate user, or \
                 a restrictive ACL. Known workaround: run Copperpour as the same operating-system \
                 user as KiCad, outside the sandbox."
            }
            Self::HandshakeFailed => {
                "A listener accepted the connection but did not complete NNG's handshake, so \
                 it is probably not KiCad's API server; another program may hold this address."
            }
            Self::TransportError => "The connection failed before a request reached KiCad.",
        }
    }
}

impl std::fmt::Display for TransportUnreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "KiCad IPC transport unreachable")
    }
}

impl std::error::Error for TransportUnreachable {}

/// Whether `error` came from a request that never reached KiCad.
///
/// The borrowing form of [`IpcFailure::from_error`], for callers that only
/// need the classification (logging a fallback) and must leave the error
/// intact. Like `from_error`, it walks the chain — never the message text.
pub fn is_transport_unreachable(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<TransportUnreachable>())
}

/// Why `error` never reached KiCad, or `None` when it did (or may have).
///
/// Classifies by type, never by message text: the [`TransportUnreachable`]
/// marker decides whether the request was unreachable, and the reason comes
/// from the detail layer above it. anyhow's `downcast_ref` searches every
/// context layer, so context a caller adds later does not hide it. A marker
/// built without that layer is an unclassified [`UnreachableReason::TransportError`].
pub fn unreachable_reason(error: &anyhow::Error) -> Option<UnreachableReason> {
    if !is_transport_unreachable(error) {
        return None;
    }
    Some(
        error
            .downcast_ref::<UnreachableDetail>()
            .map_or(UnreachableReason::TransportError, |detail| detail.reason),
    )
}

/// Redacted endpoint candidates attached to an ambiguous-endpoint unreachable error.
pub fn unreachable_candidates(error: &anyhow::Error) -> Vec<String> {
    error
        .downcast_ref::<UnreachableDetail>()
        .map(|detail| {
            detail
                .candidates
                .iter()
                .map(|candidate| crate::redact_endpoint(candidate))
                .collect()
        })
        .unwrap_or_default()
}

/// What one bounded `Ping` established about the configured endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingOutcome {
    /// KiCad answered the Ping with `AS_OK`.
    Responsive,
    /// The request never reached KiCad; `reason` says why.
    Unreachable {
        reason: UnreachableReason,
        message: String,
    },
    /// The request did not complete and may have reached the endpoint. An
    /// explicit KiCad error status (for example `AS_NOT_READY` while an editor
    /// is still starting) proves receipt; a receive timeout, a malformed
    /// reply, or a reply without a status does not. `message` carries KiCad's
    /// status text when there was one, and `status` its code.
    RequestFailed {
        message: String,
        status: Option<kiapi::common::ApiStatusCode>,
    },
}

impl PingOutcome {
    pub fn is_responsive(&self) -> bool {
        matches!(self, Self::Responsive)
    }

    /// The machine-readable failure kind, or `None` when the Ping succeeded
    /// with `AS_OK`. An error status from KiCad is `request_failed`, not `None`.
    pub fn failure_kind(&self) -> Option<&'static str> {
        match self {
            Self::Responsive => None,
            Self::Unreachable { reason, .. } => Some(reason.as_str()),
            Self::RequestFailed { .. } => Some("request_failed"),
        }
    }

    /// The full diagnostic for a failure, or `None` when the Ping succeeded
    /// with `AS_OK`.
    pub fn failure_message(&self) -> Option<&str> {
        match self {
            Self::Responsive => None,
            Self::Unreachable { message, .. } | Self::RequestFailed { message, .. } => {
                Some(message)
            }
        }
    }

    /// KiCad received the Ping and answered `AS_NOT_READY`: still starting,
    /// or held by a modal dialog such as the first-run wizard (#225).
    pub fn kicad_not_ready(&self) -> bool {
        matches!(
            self,
            Self::RequestFailed {
                status: Some(kiapi::common::ApiStatusCode::AsNotReady),
                ..
            }
        )
    }
}

/// What `GetItems` said about one class of board items.
enum Listed {
    Items(Vec<prost_types::Any>),
    /// KiCad declined to list the class at all.
    Refused(UnavailableReason),
}

/// Typed KiCad response status for a request that completed a round trip.
///
/// Keeping the numeric status in the error chain lets capability discovery
/// distinguish an unsupported/unhandled command from an unreachable editor
/// without matching human-readable error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiStatusError {
    pub code: i32,
    pub code_name: String,
    pub message: String,
}

impl ApiStatusError {
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|cause| cause.downcast_ref::<Self>())
    }

    pub fn is_unsupported(&self) -> bool {
        self.code == kiapi::common::ApiStatusCode::AsUnhandled as i32
            || self.code == kiapi::common::ApiStatusCode::AsUnimplemented as i32
    }
}

impl std::fmt::Display for ApiStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "KiCad IPC error: {} ({})",
            self.message, self.code_name
        )
    }
}

impl std::error::Error for ApiStatusError {}

/// A live document reply did not carry the identity required by its requested
/// editor kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcDocumentObservationError {
    pub editor: IpcEditorKind,
    pub reason: String,
}

impl std::fmt::Display for IpcDocumentObservationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "KiCad returned a malformed {} document identity: {}",
            self.editor.as_str(),
            self.reason
        )
    }
}

impl std::error::Error for IpcDocumentObservationError {}

/// KiCad answered for an editor whose documents carry no identity Copperpour can
/// address, rather than a malformed one. KiCad 10.x reports an open schematic
/// by its file name alone: no project and no sheet path. KiCad 11 adds the
/// schematic editor to its IPC API and reports both (#771). Nothing is
/// synthesized in its place: not from the saved file, the PCB document or the
/// caller's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcEditorIdentityUnsupported {
    pub editor: IpcEditorKind,
    /// The running KiCad's version, when the endpoint reports one.
    pub kicad_version: Option<String>,
}

impl IpcEditorIdentityUnsupported {
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|cause| cause.downcast_ref::<Self>())
    }
}

impl std::fmt::Display for IpcEditorIdentityUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kicad = self
            .kicad_version
            .as_deref()
            .map(|version| format!("KiCad {version}"))
            .unwrap_or_else(|| "This KiCad".to_string());
        write!(
            formatter,
            "{kicad} reports no project or sheet identity for its {} documents; live {} \
             editor navigation needs KiCad 11 or later",
            self.editor.as_str(),
            self.editor.as_str()
        )
    }
}

impl std::error::Error for IpcEditorIdentityUnsupported {}

/// A board-bearing operation could not resolve one exact live KiCad document.
///
/// `NoOpenDocuments` and `WrongDocument` positively prove that the requested
/// board is not open and may therefore permit the guarded file fallback.
/// `AmbiguousDocument` and `StaleDocument` do not prove absence and must fail
/// closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardTargetError {
    NoOpenDocuments {
        requested: String,
    },
    WrongDocument {
        requested: String,
        open_documents: Vec<String>,
    },
    AmbiguousDocument {
        requested: String,
        candidates: Vec<String>,
    },
    UnresolvedDocumentIdentities {
        requested: String,
        reasons: Vec<String>,
    },
    /// The selected endpoint's transport failed without ruling out a live editor.
    UnresolvedTransport {
        reason: UnreachableReason,
        message: String,
    },
    StaleDocument {
        requested: String,
        previously_bound: String,
        open_documents: Vec<String>,
    },
}

/// A reference designator did not identify one exact placed footprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FootprintTargetError {
    Missing { reference: String },
    Ambiguous { reference: String, matches: usize },
}

impl std::fmt::Display for FootprintTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { reference } => write!(formatter, "Footprint '{reference}' not found"),
            Self::Ambiguous { reference, matches } => write!(
                formatter,
                "Footprint reference '{reference}' is ambiguous: KiCad returned {matches} matches"
            ),
        }
    }
}

impl std::error::Error for FootprintTargetError {}

impl FootprintTargetError {
    fn into_preflight(self) -> PreflightRefusal {
        let reason = self.to_string();
        let cause = match self {
            Self::Missing { reference } => PreflightCause::MissingReferences {
                references: vec![reference],
            },
            Self::Ambiguous { reference, .. } => PreflightCause::DuplicateReference { reference },
        };
        PreflightRefusal::new(cause, reason)
    }
}

fn missing_footprint(reference: &str) -> PreflightRefusal {
    FootprintTargetError::Missing {
        reference: reference.to_owned(),
    }
    .into_preflight()
}

impl BoardTargetError {
    pub fn proves_not_open(&self) -> bool {
        matches!(
            self,
            Self::NoOpenDocuments { .. } | Self::WrongDocument { .. }
        )
    }
}

impl std::fmt::Display for BoardTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoOpenDocuments { requested } => write!(
                formatter,
                "requested board '{requested}' is not open because KiCad reports no PCB documents"
            ),
            Self::WrongDocument {
                requested,
                open_documents,
            } => write!(
                formatter,
                "requested board '{requested}' is not open in KiCad (open boards: {})",
                open_documents.join(", ")
            ),
            Self::AmbiguousDocument {
                requested,
                candidates,
            } => write!(
                formatter,
                "requested board '{requested}' cannot be resolved uniquely ({})",
                candidates.join("; ")
            ),
            Self::UnresolvedDocumentIdentities { requested, reasons } => write!(
                formatter,
                "KiCad's open documents cannot be compared safely with requested board '{requested}' ({})",
                reasons.join("; ")
            ),
            Self::UnresolvedTransport { message, .. } => formatter.write_str(message),
            Self::StaleDocument {
                requested,
                previously_bound,
                open_documents,
            } => write!(
                formatter,
                "requested board '{requested}' was bound to '{previously_bound}', but that document is no longer uniquely open (open boards: {})",
                open_documents.join(", ")
            ),
        }
    }
}

impl std::error::Error for BoardTargetError {}

/// Why an IPC operation failed, for callers deciding whether a file-based
/// fallback is safe.
///
/// `Unreachable` means the transport never delivered the request — IPC is
/// unconfigured (empty socket path) or the dial/send failed — so no live
/// KiCad can be holding the board, and editing the board file directly
/// cannot race an editor.
///
/// `Target` retains a typed board-identity decision. Only target errors whose
/// [`BoardTargetError::proves_not_open`] is true may permit a file fallback.
///
/// `Uncertain` means no authoritative reply established the delivered
/// request's outcome, or a transaction's rollback failed. `Preflight` is a
/// refusal Copperpour made itself ([`PreflightRefusal`]). `Rejected` covers
/// the remaining failures, including explicit API refusals.
/// KiCad is — or may be — alive on the other end, so a file edit could be
/// silently overwritten on its next save. Fail closed.
#[derive(Debug)]
pub enum IpcFailure {
    Unreachable {
        reason: UnreachableReason,
        message: String,
        candidates: Vec<String>,
    },
    Rejected {
        message: String,
        status: Option<String>,
    },
    /// A create/delete reply reported a per-item refusal. The rollback
    /// evidence determines whether other changes may still have applied.
    ItemRejected {
        message: String,
        rejection: Box<ItemRejection>,
        rollback: ItemRejectionRollback,
    },
    /// Copperpour refused the request itself, on what it read from KiCad,
    /// before KiCad kept any of it. Its message is the refusal's `reason`.
    Preflight(PreflightRefusal),
    /// A delivered request has no confirmed outcome. Never retry a mutation
    /// or fall back to a file write on this evidence.
    Uncertain(String),
    /// A timed-out batch was dropped and its exact live snapshot restored.
    Recovered(String),
    Target {
        error: BoardTargetError,
        message: String,
    },
}

impl IpcFailure {
    /// Classify an error from any [`KiCadIpcClient`] operation by walking its
    /// chain for the [`TransportUnreachable`] marker — never by matching
    /// message text.
    pub fn from_error(error: anyhow::Error) -> Self {
        let message = format!("{error:#}");
        let uncertain = error.downcast_ref::<IpcOutcomeUnknown>().is_some();
        if let Some(rejection) = error.downcast_ref::<ItemRejection>() {
            let rollback = if uncertain {
                ItemRejectionRollback::Unconfirmed
            } else if let Some(dropped) = error.downcast_ref::<ItemRejectionDropped>() {
                ItemRejectionRollback::Confirmed {
                    commit_id: dropped.commit_id.clone(),
                }
            } else {
                ItemRejectionRollback::NotEstablished
            };
            IpcFailure::ItemRejected {
                message,
                rejection: Box::new(rejection.clone()),
                rollback,
            }
        } else if uncertain {
            IpcFailure::Uncertain(message)
        } else if error.downcast_ref::<IpcBatchRecovered>().is_some() {
            IpcFailure::Recovered(message)
        } else if let Some(target) = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<BoardTargetError>().cloned())
        {
            IpcFailure::Target {
                error: target,
                message,
            }
        } else if let Some(reason) = unreachable_reason(&error) {
            IpcFailure::Unreachable {
                reason,
                message,
                candidates: unreachable_candidates(&error),
            }
        } else {
            let status = ApiStatusError::from_error(&error)
                .map(|status| status.code_name.as_str())
                .or_else(|| {
                    error
                        .downcast_ref::<ItemStatusError>()
                        .and_then(|status| status.code_name)
                });
            if let Some(refusal) = PreflightRefusal::from_error(&error) {
                let mut refusal = refusal.clone();
                refusal.kicad_status = status.map(str::to_owned);
                IpcFailure::Preflight(refusal)
            } else if let Some(target) = error.downcast_ref::<FootprintTargetError>() {
                IpcFailure::Preflight(target.clone().into_preflight())
            } else {
                IpcFailure::Rejected {
                    message,
                    status: status.map(str::to_owned),
                }
            }
        }
    }

    pub fn message(&self) -> &str {
        match self {
            IpcFailure::Unreachable { message, .. }
            | IpcFailure::Rejected { message, .. }
            | IpcFailure::ItemRejected { message, .. }
            | IpcFailure::Uncertain(message)
            | IpcFailure::Recovered(message)
            | IpcFailure::Target { message, .. } => message,
            IpcFailure::Preflight(refusal) => &refusal.reason,
        }
    }
}

/// Explicit per-item statuses from a failed create or delete request. These
/// describe KiCad's reply, not what persisted on the board.
#[derive(Debug, Clone)]
pub enum ItemRejection {
    Create {
        requested_count: usize,
        reported_created_count: usize,
        rejected_items: Vec<CreateItemRejection>,
        diagnostic: String,
    },
    Delete {
        reported_deleted_kiids: Vec<String>,
        rejected_items: Vec<DeleteItemRejection>,
        unclassified_kiids: Vec<String>,
        unreported_kiids: Vec<String>,
        diagnostic: String,
    },
}

#[derive(Debug, Clone)]
pub struct CreateItemRejection {
    pub reply_index: usize,
    pub status: kiapi::common::commands::ItemStatusCode,
    pub error_message: String,
}

#[derive(Debug, Clone)]
pub struct DeleteItemRejection {
    pub kiid: String,
    pub status: kiapi::common::commands::ItemDeletionStatus,
}

#[derive(Debug, Clone)]
pub enum ItemRejectionRollback {
    /// No transaction result establishes that these changes were dropped.
    NotEstablished,
    /// KiCad acknowledged dropping the commit; no snapshot comparison.
    Confirmed { commit_id: String },
    /// Outcome-unknown evidence takes precedence over the rejection.
    Unconfirmed,
}

impl std::fmt::Display for ItemRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Create { diagnostic, .. } | Self::Delete { diagnostic, .. } => {
                f.write_str(diagnostic)
            }
        }
    }
}

impl std::error::Error for ItemRejection {}

#[derive(Debug)]
struct ItemRejectionDropped {
    commit_id: String,
}

impl std::fmt::Display for ItemRejectionDropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KiCad batch failed; changes dropped (commit {})",
            self.commit_id
        )
    }
}

/// A refusal Copperpour decided itself, on what it read from KiCad, rather
/// than one KiCad returned (#240): a rotation a footprint's children cannot
/// follow, an item the transform cannot carry, a reference that names no
/// footprint or two, or a placement check that could not complete.
///
/// It is raised before the command that would apply the refused change, and a
/// commit already open for the write is dropped, so KiCad keeps nothing of it.
/// [`IpcFailure::from_error`] finds it by walking the error chain, as it finds
/// [`IpcOutcomeUnknown`], never by matching text; callers word it as
/// Copperpour's own refusal and name the argument it is about from `cause`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightRefusal {
    /// What was refused, for the caller to name the argument it is about.
    pub cause: PreflightCause,
    /// The whole refusal in Copperpour's words, including any failure it
    /// rests on.
    pub reason: String,
    /// An explicit KiCad status that prevented this check from completing.
    pub kicad_status: Option<String>,
    /// What this layer of an error chain says: `reason`, or for a refusal
    /// raised as context over the failure it rests on, only its own sentence,
    /// so the chain does not say that failure twice.
    headline: String,
}

/// What a [`PreflightRefusal`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightCause {
    /// Footprint `reference` cannot take the rotation asked of it: one of its
    /// children has no faithful form at that angle.
    Rotation { reference: String },
    /// No footprint on the board carries these references, in the order
    /// they were asked for.
    MissingReferences { references: Vec<String> },
    /// More than one footprint on the board carries `reference`.
    DuplicateReference { reference: String },
    /// Footprint `reference` holds an item of `item_type`, which Copperpour
    /// cannot carry along when it moves or rotates the footprint.
    UnsupportedItem {
        reference: String,
        item_type: String,
    },
    /// A prerequisite could not be established. This may include a lookup
    /// that failed without a more specific cause naming the argument.
    CheckIncomplete,
}

impl PreflightRefusal {
    pub fn missing_footprint(reference: &str) -> Self {
        missing_footprint(reference)
    }

    pub fn check_failed(reason: impl Into<String>) -> Self {
        Self::new(PreflightCause::CheckIncomplete, reason)
    }

    fn missing_footprint_kiid(reference: &str) -> Self {
        Self::check_failed(format!("footprint '{reference}' has no KIID"))
    }

    pub fn new(cause: PreflightCause, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            cause,
            headline: reason.clone(),
            reason,
            kicad_status: None,
        }
    }

    /// The refusal of a write whose check failed with `error`, to attach as
    /// context over it. The context keeps `error`'s chain, so a check that
    /// failed because KiCad went away or never answered still classifies as
    /// that; `reason` carries `error`'s text for the caller.
    pub fn check_incomplete(headline: impl Into<String>, error: &anyhow::Error) -> Self {
        let headline = headline.into();
        Self {
            cause: PreflightCause::CheckIncomplete,
            reason: format!("{headline}: {error:#}"),
            headline,
            kicad_status: None,
        }
    }

    /// The refusal anywhere in `error`'s chain, root or context.
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.downcast_ref::<Self>()
    }
}

impl std::fmt::Display for PreflightRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.headline)
    }
}

impl std::error::Error for PreflightRefusal {}

/// KiCad's reply did not decode as an IPC response envelope with a known
/// status. The client puts it under an [`IpcOutcomeUnknown`], so the caller
/// still treats the command's outcome as unknown, and lets it tell a
/// malformed reply from one that never arrived.
#[derive(Debug, thiserror::Error)]
#[error("the reply is not a well-formed KiCad IPC response")]
pub struct MalformedReply;

/// The request was sent, but no authoritative response was obtained.
#[derive(Debug)]
pub struct IpcOutcomeUnknown {
    pub command: String,
    pub reason: String,
}

impl IpcOutcomeUnknown {
    /// The advice appended to the diagnostic when the caller may have written.
    pub const MUTATION_RETRY_ADVICE: &str =
        ". Do not retry the mutation until the live board has been reconciled";

    /// Diagnostic for a caller that knows the failed exchange was read-only.
    pub fn read_failure(&self) -> String {
        format!(
            "KiCad could not complete IPC read {}: {}",
            self.command, self.reason
        )
    }

    fn format_read_error(error: &anyhow::Error) -> String {
        error
            .downcast_ref::<Self>()
            .map_or_else(|| format!("{error:#}"), Self::read_failure)
    }
}

impl std::fmt::Display for IpcOutcomeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KiCad IPC outcome unknown for {}: {}{}",
            self.command,
            self.reason,
            Self::MUTATION_RETRY_ADVICE
        )
    }
}

impl std::error::Error for IpcOutcomeUnknown {}

/// A zone [`KiCadIpcClient::add_zone`] created: its id when KiCad reported
/// one, and how the refill KiCad was asked for after it went.
#[derive(Debug)]
pub struct AddedZone {
    pub id: Option<String>,
    pub refill: Result<()>,
}

fn verify_after_write<T>(
    command: &str,
    document: &kiapi::common::types::DocumentSpecifier,
    target: &str,
    result: Result<T>,
) -> Result<T> {
    result.map_err(|error| {
        IpcOutcomeUnknown {
            command: command.into(),
            reason: format!(
                "{target} on {:?}: KiCad accepted the write, but readback failed: {error:#}",
                board_document_path(document)
            ),
        }
        .into()
    })
}

fn delete_inventory_refusal(error: anyhow::Error) -> anyhow::Error {
    let refusal = PreflightRefusal::check_incomplete(
        "Cannot verify the deletion target; no delete was sent",
        &error,
    );
    error.context(refusal)
}

#[derive(Debug)]
pub struct IpcBatchRecovered {
    pub commit_id: String,
}

impl std::fmt::Display for IpcBatchRecovered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KiCad batch {} aborted after a late reply; rollback confirmed and exact live snapshot restored", self.commit_id)
    }
}

impl std::error::Error for IpcBatchRecovered {}

#[derive(Debug)]
struct LateReply;

impl std::fmt::Display for LateReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KiCad answered after the operation timeout")
    }
}

impl std::error::Error for LateReply {}

struct RecoveryWindow {
    document: kiapi::common::types::DocumentSpecifier,
    contents: String,
    receive_timeout: std::time::Duration,
    budget: std::time::Duration,
    deadline: Option<std::time::Instant>,
}

impl std::fmt::Display for IpcFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message())
    }
}

pub struct KiCadIpcClient {
    socket_path: String,
    /// Set only by [`Self::ambiguous`]: the sockets detection could not tell
    /// apart, named by the not-configured refusal (#374).
    ambiguous_candidates: Vec<String>,
    kicad_token: String,
    client_name: String,
    bound_board: std::sync::Mutex<Option<BoundBoardTarget>>,
    recovery: Option<std::sync::Mutex<RecoveryWindow>>,
}

#[derive(Clone)]
struct BoundBoardTarget {
    requested: PathBuf,
    document: kiapi::common::types::DocumentSpecifier,
}

/// Connect through NNG and bound its protocol negotiation. Closing the socket
/// cancels a dial still in progress.
fn dial_nng_within(
    socket: &nng::Socket,
    url: String,
    timeout: std::time::Duration,
) -> nng::Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let dial_socket = socket.clone();
    std::thread::spawn(move || {
        let _ = tx.send(dial_socket.dial(&url));
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => {
            socket.close();
            Err(nng::Error::TimedOut)
        }
    }
}

impl KiCadIpcClient {
    /// Create a client connecting to the given IPC socket path.
    /// If empty, tries KICAD_API_SOCKET environment variable.
    ///
    /// This is the last-resort fallback for embedders that construct a client
    /// directly. Copperpour's server resolves the address once at startup — config
    /// file, then the env var, then [`crate::socket::detect_ipc_address`] — and
    /// hands the result in, so an empty path here means that resolution already
    /// came up empty.
    pub fn new(socket_path: impl Into<String>) -> Self {
        let path = socket_path.into();
        let effective_path = if path.is_empty() {
            std::env::var("KICAD_API_SOCKET").unwrap_or_default()
        } else {
            path
        };
        KiCadIpcClient {
            socket_path: effective_path,
            ambiguous_candidates: Vec::new(),
            kicad_token: std::env::var("KICAD_API_TOKEN").unwrap_or_default(),
            client_name: format!("copperpour-{}", std::process::id()),
            bound_board: std::sync::Mutex::new(None),
            recovery: None,
        }
    }

    /// A client for an endpoint detection could not settle: several sockets
    /// qualify and not exactly one answered (`IpcDetection::Ambiguous`).
    ///
    /// It has no address, and `KICAD_API_SOCKET` is not consulted either:
    /// every request fails as not configured, naming `candidates`, and none
    /// of them is dialled. The candidates are the ones detection already
    /// found, so building this refusal costs no second round of Pings.
    pub fn ambiguous(candidates: Vec<String>) -> Self {
        let mut client = Self::new("");
        client.socket_path.clear();
        client.ambiguous_candidates = candidates;
        client
    }

    /// Create a client with an explicit API token.
    ///
    /// KiCad supplies this token to executable plugins through
    /// `KICAD_API_TOKEN`. This constructor is useful for clients that obtain
    /// the connection details through another discovery mechanism.
    pub fn new_with_token(socket_path: impl Into<String>, token: impl Into<String>) -> Self {
        let mut client = Self::new(socket_path);
        client.kicad_token = token.into();
        client
    }

    fn dial_url(&self) -> String {
        // inproc:// is same-process only and lets mock editors avoid TCP port races.
        if self.socket_path.starts_with("ipc://")
            || self.socket_path.starts_with("tcp://")
            || self.socket_path.starts_with("inproc://")
        {
            self.socket_path.clone()
        } else {
            format!("ipc://{}", self.socket_path)
        }
    }

    /// A fresh NNG dial can establish that the old peer is gone while a
    /// request on another connection is still waiting for its reply. Only
    /// an explicit refusal or missing listener is evidence of absence.
    pub fn no_listener_within(&self, timeout: std::time::Duration) -> bool {
        if self.socket_path.is_empty() {
            return false;
        }
        let Ok(socket) = nng::Socket::new(nng::Protocol::Req0) else {
            return false;
        };
        dial_nng_within(&socket, self.dial_url(), timeout).is_err_and(|error| {
            UnreachableReason::from_dial_error(error) == UnreachableReason::NoListener
        })
    }

    /// Send a protobuf command and return the response Any.
    fn send_command(
        &self,
        command: &impl Message,
        type_name: &str,
    ) -> Result<Option<prost_types::Any>> {
        self.send_command_within(command, type_name, COMMAND_RECV_TIMEOUT)
    }

    /// As [`Self::send_command`], for a caller whose own deadline is shorter
    /// than [`COMMAND_RECV_TIMEOUT`]: `recv_timeout` is how long this one call
    /// may wait for KiCad's reply. Timing out that way is an ordinary reply
    /// failure, not a [`TransportUnreachable`] one — the caller ran out of
    /// patience, which is no evidence about the endpoint.
    fn send_command_within(
        &self,
        command: &impl Message,
        type_name: &str,
        recv_timeout: std::time::Duration,
    ) -> Result<Option<prost_types::Any>> {
        self.send_command_with_deadline(command, type_name, recv_timeout, None)
    }

    fn send_command_with_deadline(
        &self,
        command: &impl Message,
        type_name: &str,
        recv_timeout: std::time::Duration,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<prost_types::Any>> {
        if self.socket_path.is_empty() {
            // Several sockets qualifying is the one unconfigured state the
            // user can settle in one step, so name them (#374).
            if !self.ambiguous_candidates.is_empty() {
                return Err(unreachable_error_with_candidates(
                    UnreachableReason::NotConfigured,
                    ambiguous_endpoint_message(&self.ambiguous_candidates),
                    self.ambiguous_candidates.clone(),
                ));
            }
            return Err(unreachable_error(
                UnreachableReason::NotConfigured,
                "KiCAD IPC socket path not configured. To fix: \
                 (1) in KiCAD, enable Preferences > Plugins > 'Enable KiCad API' \
                 (KiCad > Preferences on macOS) and copy the listed ipc:// address; \
                 (2) paste it into the 'IPC Socket' field of the Copperpour settings dialog \
                 (Tools > External Plugins > Copperpour) and save; \
                 (3) restart the AI client so the server rereads settings. \
                 Alternatively set ipc_socket_path in the plugin's settings.json or launch \
                 via KiCAD (which sets KICAD_API_SOCKET). \
                 Full guide: https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
            ));
        }

        let request = kiapi::common::ApiRequest {
            header: Some(kiapi::common::ApiRequestHeader {
                kicad_token: self.kicad_token.clone(),
                client_name: self.client_name.clone(),
            }),
            message: Some(pack_any(command, type_name)),
        };

        let request_bytes = request.encode_to_vec();
        debug!(
            "[BETA] IPC → {} ({} bytes) to {}",
            type_name,
            request_bytes.len(),
            crate::redact_endpoint(&self.socket_path)
        );

        // Connect via NNG req0 socket
        let socket =
            nng::Socket::new(nng::Protocol::Req0).context("Failed to create NNG socket")?;

        // Bound every step: a busy or wedged KiCAD must produce an error the
        // tools can surface, never an indefinite hang (the predecessor
        // project's sync/autoroute hangs blocked for >600 s on exactly this).
        // The receive bound is the caller's, so a caller on a deadline gets
        // its own answer back by then rather than this command's default.
        use nng::options::Options;
        let recovery_remaining = self.recovery_remaining()?;
        let before_deadline = |timeout| {
            deadline.map_or(timeout, |end| {
                std::cmp::min(
                    timeout,
                    end.saturating_duration_since(std::time::Instant::now()),
                )
            })
        };
        let recv_timeout = if let Some(window) = &self.recovery {
            let window = window
                .lock()
                .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
            recovery_remaining
                .unwrap_or(window.receive_timeout)
                .min(recv_timeout)
        } else {
            recv_timeout
        };
        // Do not let the request timer retransmit a mutation while waiting
        // for its original reply. Peer-disconnect resends are an NNG protocol
        // limitation, so uncertainty still never authorizes automatic retry.
        if self.recovery.is_some() || deadline.is_some() {
            socket.set_opt::<nng::options::protocol::reqrep::ResendTime>(None)?;
        }
        let send_bound = || {
            before_deadline(
                recovery_remaining
                    .unwrap_or(COMMAND_SEND_TIMEOUT)
                    .min(COMMAND_SEND_TIMEOUT),
            )
        };
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(recv_timeout))
            .context("Failed to set NNG receive timeout")?;

        let dial_url = self.dial_url();
        let diagnostic_dial_url = crate::redact_endpoint(&dial_url);
        let dial_error = |error: nng::Error| {
            let reason = UnreachableReason::from_dial_error(error);
            unreachable_error(
                reason,
                format!(
                    "Cannot connect to KiCad IPC at {diagnostic_dial_url}: {error}. {} Guide: \
                     https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
                    reason.explanation()
                ),
            )
        };
        if recovery_remaining.is_some() || deadline.is_some() {
            // A synchronous NNG dial can wait ten seconds for negotiation on a
            // silent listener (#531). Bound the dial and handshake by the
            // caller's deadline while still returning a refused dial at once.
            dial_nng_within(&socket, dial_url, send_bound()).map_err(dial_error)?;
        } else {
            socket.dial(&dial_url).map_err(dial_error)?;
        }

        // Send request
        socket
            .set_opt::<nng::options::SendTimeout>(Some(send_bound()))
            .context("Failed to set NNG send timeout")?;
        let msg = nng::Message::from(request_bytes.as_slice());
        socket.send(msg).map_err(|(_, error)| {
            unreachable_error(
                UnreachableReason::TransportError,
                format!("NNG send failed: {error}"),
            )
        })?;

        // NNG cancels a req0 request when recv times out; a second recv would
        // be IncorrectState. Keep ONE receive alive through both windows and
        // judge lateness by arrival time, without sending the request again.
        let receive_started = std::time::Instant::now();
        let receive_config = (|| -> Result<()> {
            let timeout = if let Some(remaining) = self.recovery_remaining()? {
                remaining
            } else if let Some(window) = &self.recovery {
                recv_timeout
                    + window
                        .lock()
                        .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?
                        .budget
            } else {
                recv_timeout
            };
            socket.set_opt::<nng::options::RecvTimeout>(Some(before_deadline(timeout)))?;
            Ok(())
        })();
        receive_config.map_err(|error| {
            error.context(IpcOutcomeUnknown {
                command: type_name.into(),
                reason: "receive configuration failed after send".into(),
            })
        })?;
        let reply = socket.recv().map_err(|e| {
            anyhow::Error::new(IpcOutcomeUnknown {
                command: type_name.to_string(),
                reason: format!("NNG recv failed after send: {e}"),
            })
        })?;
        let late = self.recovery.is_some()
            && recovery_remaining.is_none()
            && receive_started.elapsed() >= recv_timeout;
        if late {
            let mut window = self
                .recovery
                .as_ref()
                .expect("checked recovery")
                .lock()
                .map_err(|_| IpcOutcomeUnknown {
                    command: type_name.into(),
                    reason: "recovery lock poisoned after late reply".into(),
                })?;
            window.deadline = Some(receive_started + recv_timeout + window.budget);
        }

        let malformed = |reason: String| {
            anyhow::Error::new(MalformedReply).context(IpcOutcomeUnknown {
                command: type_name.to_string(),
                reason,
            })
        };
        let response = kiapi::common::ApiResponse::decode(reply.as_slice())
            .map_err(|error| malformed(format!("Failed to decode ApiResponse: {error}")))?;

        // A response without an envelope status is malformed, not success.
        let status = response
            .status
            .as_ref()
            .ok_or_else(|| malformed("KiCad IPC response is missing its status".to_string()))?;
        let code = kiapi::common::ApiStatusCode::try_from(status.status)
            .map_err(|_| malformed("unknown response status code".to_string()))?;
        if late {
            // BeginCommit has no known id yet; EndCommit may have published.
            // Neither may be followed by a blind drop.
            if type_name.ends_with("BeginCommit") || type_name.ends_with("EndCommit") {
                return Err(anyhow::Error::new(IpcOutcomeUnknown {
                    command: type_name.to_string(),
                    reason: "late transaction-boundary reply; no automatic rollback attempted"
                        .into(),
                }));
            }
            return Err(anyhow::Error::new(LateReply));
        }
        if code != kiapi::common::ApiStatusCode::AsOk {
            let msg = if status.error_message.is_empty() {
                format!("{:?}", code)
            } else {
                status.error_message.clone()
            };
            if deadline.is_some() {
                // A deadline is a health probe's or a save's; name which.
                debug!("[BETA] IPC {} ← {}", type_name, code.as_str_name());
            } else {
                debug!("[BETA] IPC ← error: {} ({})", msg, code.as_str_name());
            }
            return Err(anyhow::Error::new(ApiStatusError {
                code: code as i32,
                code_name: code.as_str_name().to_string(),
                message: msg,
            }));
        }

        debug!("[BETA] IPC ← OK");
        Ok(response.message)
    }

    // ─── Public API (same interface as before, tools don't change) ───────

    fn recovery_remaining(&self) -> Result<Option<std::time::Duration>> {
        let Some(window) = &self.recovery else {
            return Ok(None);
        };
        let window = window
            .lock()
            .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
        let Some(deadline) = window.deadline else {
            return Ok(None);
        };
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(anyhow::Error::new(IpcOutcomeUnknown {
                command: "batch recovery".into(),
                reason: "shared recovery deadline exhausted".into(),
            }));
        }
        Ok(Some(remaining))
    }

    /// Opt one exact-board batch into bounded late-reply recovery. Ordinary
    /// calls and other clients keep their existing timeout behavior.
    pub fn run_commit_recovering_in<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_recovering_with_limits(
            document,
            description,
            operation,
            COMMAND_RECV_TIMEOUT,
            std::time::Duration::from_secs(30),
            false,
        )
    }

    /// Recover a late write using an exact snapshot, which must be one
    /// `kicad_pcb` S-expression, and require typed acknowledgement of the
    /// commit boundaries.
    pub fn run_commit_recovering_checked_in<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_recovering_with_limits(
            document,
            description,
            operation,
            COMMAND_RECV_TIMEOUT,
            std::time::Duration::from_secs(30),
            true,
        )
    }

    fn run_commit_recovering_with_limits<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        receive_timeout: std::time::Duration,
        budget: std::time::Duration,
        checked: bool,
    ) -> Result<T> {
        let snapshot = || {
            anyhow::ensure!(
                self.get_board_document()? == document,
                "recovery target changed before batch"
            );
            self.recovery_snapshot_in(document.clone(), checked)
        };
        // A checked rollback is proven by byte equality with this snapshot,
        // so it must be a board: the post-drop read then is one too.
        let contents = if checked {
            snapshot()
                .and_then(|contents| {
                    let root = copperpour_sexp::parse_sexp(&contents)
                        .context("the reply does not parse")?;
                    // `parse_sexp` wraps several top-level forms, or a list
                    // and a tail it cannot parse, in one list whose first
                    // child is no atom; text that opens with an atom is
                    // refused by the leading `(`.
                    anyhow::ensure!(
                        contents.trim_start().starts_with('(')
                            && matches!(root.get(0), Some(copperpour_sexp::SexpNode::Atom(head)) if head == "kicad_pcb"),
                        "the reply is not a kicad_pcb document"
                    );
                    Ok(contents)
                })
                .map_err(|error| {
                    PreflightRefusal::check_failed(format!(
                        "Cannot read the pre-commit recovery snapshot: {}",
                        IpcOutcomeUnknown::format_read_error(&error)
                    ))
                })?
        } else {
            snapshot()?
        };
        let scoped = Self {
            socket_path: self.socket_path.clone(),
            ambiguous_candidates: self.ambiguous_candidates.clone(),
            kicad_token: self.kicad_token.clone(),
            client_name: self.client_name.clone(),
            bound_board: std::sync::Mutex::new(
                self.bound_board
                    .lock()
                    .map_err(|_| anyhow::anyhow!("bound board lock poisoned"))?
                    .clone(),
            ),
            recovery: Some(std::sync::Mutex::new(RecoveryWindow {
                document,
                contents,
                receive_timeout,
                budget,
                deadline: None,
            })),
        };
        scoped.run_commit_with_reply_policy(description, operation, checked)
    }

    fn recover_late_batch(&self, commit_id: &str, checked: bool) -> Result<()> {
        let window = self.recovery.as_ref().context("no batch recovery window")?;
        let (document, contents) = {
            let window = window
                .lock()
                .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
            (window.document.clone(), window.contents.clone())
        };
        self.recovery_remaining()?;
        anyhow::ensure!(
            self.get_board_document()? == document,
            "recovery target changed before drop"
        );
        if checked {
            self.end_commit_checked(
                commit_id,
                kiapi::common::commands::CommitAction::CmaDrop,
                "",
            )?;
        } else {
            self.drop_commit(commit_id)?;
        }
        anyhow::ensure!(
            self.get_board_document()? == document,
            "recovery target changed after drop"
        );
        let observed = self.recovery_snapshot_in(document, checked)?;
        self.recovery_remaining()?;
        anyhow::ensure!(observed == contents, "live snapshot differs after rollback");
        Ok(())
    }

    /// Read the exact bound board's serialized contents without saving.
    pub fn save_verified_board_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<String> {
        self.recovery_snapshot_in(document, true)
    }

    fn recovery_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        checked: bool,
    ) -> Result<String> {
        let reply = self.send_command(
            &kiapi::common::commands::SaveDocumentToString {
                document: Some(document.clone()),
            },
            "kiapi.common.commands.SaveDocumentToString",
        )?;
        let response: kiapi::common::commands::SavedDocumentResponse = if checked {
            unpack_typed(
                reply,
                "SaveDocumentToString",
                "kiapi.common.commands.SavedDocumentResponse",
            )?
        } else {
            unpack_required(reply, "SaveDocumentToString")?
        };
        anyhow::ensure!(
            response.document.as_ref() == Some(&document),
            "snapshot response names a different or missing document"
        );
        anyhow::ensure!(
            !response.contents.is_empty(),
            "KiCad returned an empty recovery snapshot"
        );
        Ok(response.contents)
    }

    /// Check if KiCAD is reachable.
    pub fn ping(&self) -> Result<bool> {
        Ok(self.ping_outcome().is_responsive())
    }

    /// Ping KiCad and report why it did not answer, when it did not.
    ///
    /// A request that never arrived ([`PingOutcome::Unreachable`]) is kept
    /// apart from one that did not complete and may have arrived
    /// ([`PingOutcome::RequestFailed`]),
    /// and only the former carries an [`UnreachableReason`].
    pub fn ping_outcome(&self) -> PingOutcome {
        let ping = kiapi::common::commands::Ping {};
        match self.send_command(&ping, "kiapi.common.commands.Ping") {
            Ok(_) => PingOutcome::Responsive,
            Err(e) => {
                // The address, because a failed ping never reaches a caller as
                // an error: callers that keep only `ping()`'s `false` leave the
                // server log as the one record of which endpoint went unheard.
                warn!(
                    "[BETA] Ping to {} failed: {}",
                    if self.socket_path.is_empty() {
                        "<unconfigured socket>".to_string()
                    } else {
                        crate::redact_endpoint(&self.socket_path)
                    },
                    e
                );
                // An unreachable failure's outermost context is already the
                // whole sentence; the chain below it is only the marker.
                match unreachable_reason(&e) {
                    Some(reason) => PingOutcome::Unreachable {
                        reason,
                        message: e.to_string(),
                    },
                    None => PingOutcome::RequestFailed {
                        message: format!("{e:#}"),
                        status: ApiStatusError::from_error(&e).and_then(|status| {
                            kiapi::common::ApiStatusCode::try_from(status.code).ok()
                        }),
                    },
                }
            }
        }
    }

    /// Observe the running KiCad version through the typed IPC command.
    pub fn get_kicad_version(&self) -> Result<IpcKiCadVersion> {
        self.get_kicad_version_before(None)
    }

    /// Observe a typed version reply within the caller's read-only probe budget.
    pub fn get_kicad_version_before(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<IpcKiCadVersion> {
        let command = kiapi::common::commands::GetVersion {};
        let response = unpack_health_response::<kiapi::common::commands::GetVersionResponse>(
            self.send_command_with_deadline(
                &command,
                "kiapi.common.commands.GetVersion",
                COMMAND_RECV_TIMEOUT,
                deadline,
            )?,
            "GetVersion",
            "kiapi.common.commands.GetVersionResponse",
            deadline,
        )?;
        let version = match response.version {
            Some(version) => version,
            None if deadline.is_some() => return Err(HealthProbePayloadError.into()),
            None => anyhow::bail!("GetVersion response did not contain a KiCad version"),
        };
        Ok(IpcKiCadVersion {
            major: version.major,
            minor: version.minor,
            patch: version.patch,
            full_version: version.full_version,
        })
    }

    /// Query open documents for one explicit editor type.
    pub fn get_open_documents_for(
        &self,
        editor: IpcEditorKind,
    ) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        self.get_open_documents_before(editor, None)
    }

    /// Observe available documents within the caller's read-only probe budget.
    pub fn get_open_documents_before(
        &self,
        editor: IpcEditorKind,
        deadline: Option<std::time::Instant>,
    ) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        let document_type = match editor {
            IpcEditorKind::Schematic => kiapi::common::types::DocumentType::DoctypeSchematic,
            IpcEditorKind::Pcb => kiapi::common::types::DocumentType::DoctypePcb,
        };
        let command = kiapi::common::commands::GetOpenDocuments {
            r#type: document_type as i32,
        };
        let response = unpack_health_response::<kiapi::common::commands::GetOpenDocumentsResponse>(
            self.send_command_with_deadline(
                &command,
                "kiapi.common.commands.GetOpenDocuments",
                COMMAND_RECV_TIMEOUT,
                deadline,
            )?,
            "GetOpenDocuments",
            "kiapi.common.commands.GetOpenDocumentsResponse",
            deadline,
        )?;
        if deadline.is_some() {
            for document in &response.documents {
                editor_document_from_specifier(editor, document.clone())
                    .context(HealthProbePayloadError)?;
            }
        }
        Ok(response.documents)
    }

    /// Observe the editor/document surface exposed by the configured endpoint.
    ///
    /// KiCad 10 does not expose a stable typed query for the foreground frame,
    /// active document, or active schematic sheet. Those facts remain null and
    /// the capability matrix states why; open-document order is never treated
    /// as active state.
    pub fn observe_editor_state(&self) -> Result<IpcEditorStateObservation> {
        let version = self.get_kicad_version()?;
        let editors = [IpcEditorKind::Schematic, IpcEditorKind::Pcb]
            .into_iter()
            .map(|editor| self.observe_editor(editor, &version))
            .collect::<Result<Vec<_>>>()?;
        Ok(IpcEditorStateObservation {
            kicad_version: version,
            evidence_source: "kicad_ipc".to_string(),
            editors,
            active_editor: None,
            active_document: None,
            active_sheet_instance: None,
            limitations: vec![
                "The configured IPC endpoint cannot enumerate every running KiCad frame or endpoint."
                    .to_string(),
                "KiCad 10 exposes no stable typed foreground-frame, active-document, or active-sheet query; open-document order is not active-state evidence."
                    .to_string(),
            ],
        })
    }

    /// Read the selection for one exact live editor/document/sheet context.
    ///
    /// The requested identity is matched against `GetOpenDocuments` before
    /// and after `GetSelection`. KiCad's `SelectionResponse` has no response
    /// header, so this bounded document readback is the freshness boundary:
    /// a disappeared or retargeted document is never reported as a valid
    /// selection from the caller's context.
    pub fn observe_selection(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<IpcSelectionObservation> {
        let before = self.resolve_selection_document(requested)?;
        let command = kiapi::common::commands::GetSelection {
            header: Some(header_for(before.clone())),
            types: Vec::new(),
        };
        let response = unpack_required::<kiapi::common::commands::SelectionResponse>(
            self.send_command(&command, "kiapi.common.commands.GetSelection")?,
            "GetSelection",
        )?;
        let selected_objects = response
            .items
            .iter()
            .map(|item| decode_selected_object(requested.editor, item))
            .collect::<Result<Vec<_>>>()?;

        let after = self
            .resolve_selection_document(requested)
            .map_err(|error| {
                let (candidates, reason) = IpcSelectionObservationError::from_error(&error)
                    .map(|selection| (selection.candidates.clone(), selection.reason.clone()))
                    .unwrap_or_else(|| (Vec::new(), error.to_string()));
                anyhow::Error::new(IpcSelectionObservationError {
                    kind: IpcSelectionObservationErrorKind::StaleEditorState,
                    editor: requested.editor,
                    requested: editor_document_label(requested),
                    candidates,
                    reason: format!("document context changed during selection readback: {reason}"),
                })
            })?;
        if before != after {
            return Err(anyhow::Error::new(IpcSelectionObservationError {
                kind: IpcSelectionObservationErrorKind::StaleEditorState,
                editor: requested.editor,
                requested: editor_document_label(requested),
                candidates: vec![document_specifier_label(&after)],
                reason: "document identity changed during selection readback".to_string(),
            }));
        }

        Ok(IpcSelectionObservation {
            project: requested.project.clone(),
            document: requested.clone(),
            editor: requested.editor,
            sheet_instance_path: requested.sheet_instance_path.clone(),
            selected_objects,
            evidence_source: "kicad_ipc_get_selection_with_document_readback".to_string(),
        })
    }

    /// Mutate one exact editor selection and prove the complete resulting set
    /// through a fresh typed `GetSelection` observation.
    pub fn mutate_selection(
        &self,
        requested: &IpcEditorDocument,
        operation: IpcSelectionMutation,
        requested_kiids: &[String],
    ) -> Result<IpcSelectionMutationResult> {
        let mut unique = BTreeSet::new();
        if requested_kiids.iter().any(|kiid| kiid.is_empty()) {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                Vec::new(),
                Vec::new(),
                IpcSelectionMutationErrorKind::InvalidRequest,
                "selection KIIDs must not be empty",
            ));
        }
        if requested_kiids.iter().any(|kiid| !unique.insert(kiid)) {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                Vec::new(),
                Vec::new(),
                IpcSelectionMutationErrorKind::InvalidRequest,
                "selection mutation contains a duplicate KIID",
            ));
        }
        match operation {
            IpcSelectionMutation::Clear if !requested_kiids.is_empty() => {
                return Err(selection_mutation_error(
                    operation,
                    requested_kiids,
                    Vec::new(),
                    Vec::new(),
                    IpcSelectionMutationErrorKind::InvalidRequest,
                    "clear selection does not accept object KIIDs",
                ));
            }
            IpcSelectionMutation::Add | IpcSelectionMutation::Remove
                if requested_kiids.is_empty() =>
            {
                return Err(selection_mutation_error(
                    operation,
                    requested_kiids,
                    Vec::new(),
                    Vec::new(),
                    IpcSelectionMutationErrorKind::InvalidRequest,
                    "add and remove selection require at least one object KIID",
                ));
            }
            _ => {}
        }

        let before = self.observe_selection(requested)?;
        let document = self.resolve_selection_document(requested)?;
        let items = requested_kiids
            .iter()
            .map(|kiid| kiapi::common::types::Kiid {
                value: kiid.clone(),
            })
            .collect::<Vec<_>>();
        let response = match operation {
            IpcSelectionMutation::Clear => self.send_command(
                &kiapi::common::commands::ClearSelection {
                    header: Some(header_for(document)),
                },
                "kiapi.common.commands.ClearSelection",
            )?,
            IpcSelectionMutation::Add => self.send_command(
                &kiapi::common::commands::AddToSelection {
                    header: Some(header_for(document)),
                    items,
                },
                "kiapi.common.commands.AddToSelection",
            )?,
            IpcSelectionMutation::Remove => self.send_command(
                &kiapi::common::commands::RemoveFromSelection {
                    header: Some(header_for(document)),
                    items,
                },
                "kiapi.common.commands.RemoveFromSelection",
            )?,
        };
        let _: kiapi::common::commands::SelectionResponse =
            unpack_required(response, "selection mutation")?;
        let after = self.observe_selection(requested)?;

        let before_kiids = selection_kiids(&before);
        let after_kiids = selection_kiids(&after);
        let mut expected = before_kiids.iter().cloned().collect::<BTreeSet<_>>();
        match operation {
            IpcSelectionMutation::Clear => expected.clear(),
            IpcSelectionMutation::Add => expected.extend(requested_kiids.iter().cloned()),
            IpcSelectionMutation::Remove => {
                for kiid in requested_kiids {
                    expected.remove(kiid);
                }
            }
        }
        let expected_kiids = expected.into_iter().collect::<Vec<_>>();
        if expected_kiids != after_kiids {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                before_kiids,
                after_kiids,
                IpcSelectionMutationErrorKind::ReadbackMismatch,
                "post-operation GetSelection did not match the requested exact set transition",
            ));
        }

        Ok(IpcSelectionMutationResult {
            operation,
            requested_kiids: requested_kiids.to_vec(),
            before,
            after,
            evidence_source: "kicad_ipc_selection_mutation_with_get_selection_readback".to_string(),
        })
    }

    /// Prove that one exact editor/document/sheet identity is currently open.
    ///
    /// This is the read-only context gate used by semantic target resolution;
    /// it shares the same no-fallback matching rules as selection observation
    /// without issuing a selection query.
    pub fn observe_exact_open_document(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<IpcEditorDocument> {
        let document = self.resolve_selection_document(requested)?;
        editor_document_from_specifier(requested.editor, document)
    }

    fn resolve_selection_document(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<kiapi::common::types::DocumentSpecifier> {
        let raw_documents = self.get_open_documents_for(requested.editor)?;
        let mut documents = Vec::with_capacity(raw_documents.len());
        for raw in raw_documents {
            let observed = match editor_document_from_specifier(requested.editor, raw.clone()) {
                Ok(observed) => observed,
                Err(error) => {
                    if let Some(identity) = IpcEditorIdentityUnsupported::from_error(&error) {
                        // Best effort: a standalone KiCad 10 schematic editor
                        // does not answer GetVersion.
                        return Err(anyhow::Error::new(IpcEditorIdentityUnsupported {
                            kicad_version: self
                                .get_kicad_version()
                                .ok()
                                .map(|version| version.full_version),
                            ..identity.clone()
                        }));
                    }
                    return Err(error);
                }
            };
            documents.push((raw, observed));
        }

        let candidate_labels = documents
            .iter()
            .map(|(_, document)| editor_document_label(document))
            .collect::<Vec<_>>();
        let same_project = documents
            .iter()
            .filter(|(_, document)| document.project == requested.project)
            .collect::<Vec<_>>();
        if same_project.is_empty() && !documents.is_empty() {
            return Err(selection_target_error(
                IpcSelectionObservationErrorKind::WrongProject,
                requested,
                candidate_labels,
                "no open document belongs to the requested project",
            ));
        }

        let exact = same_project
            .into_iter()
            .filter(|(_, document)| selection_document_identity_matches(requested, document))
            .collect::<Vec<_>>();
        if exact.is_empty() {
            let kind = match requested.editor {
                IpcEditorKind::Schematic => IpcSelectionObservationErrorKind::WrongSheetInstance,
                IpcEditorKind::Pcb => IpcSelectionObservationErrorKind::WrongDocument,
            };
            return Err(selection_target_error(
                kind,
                requested,
                candidate_labels,
                "the exact requested document or sheet instance is not open",
            ));
        }
        if exact.len() != 1 {
            return Err(selection_target_error(
                IpcSelectionObservationErrorKind::AmbiguousDocument,
                requested,
                exact
                    .iter()
                    .map(|(_, document)| editor_document_label(document))
                    .collect(),
                "KiCad returned duplicate exact document identities",
            ));
        }
        Ok(exact[0].0.clone())
    }

    fn observe_editor(
        &self,
        editor: IpcEditorKind,
        version: &IpcKiCadVersion,
    ) -> Result<IpcEditorObservation> {
        let documents = match self.get_open_documents_for(editor) {
            Ok(documents) => documents,
            Err(error) => {
                if let Some(status) = ApiStatusError::from_error(&error) {
                    if status.is_unsupported() {
                        return Ok(IpcEditorObservation {
                            editor,
                            addressable: false,
                            documents: Vec::new(),
                            capabilities: editor_capabilities(editor, version, false),
                            unavailable_reason: Some(format!(
                                "GetOpenDocuments is {} on this endpoint",
                                status.code_name
                            )),
                        });
                    }
                }
                return Err(error);
            }
        };

        let mut observed = Vec::with_capacity(documents.len());
        let mut unsupported = None;
        for document in documents {
            match editor_document_from_specifier(editor, document) {
                Ok(document) => observed.push(document),
                Err(error) => match IpcEditorIdentityUnsupported::from_error(&error) {
                    Some(identity) => unsupported = Some(identity.clone()),
                    // A malformed identity stays a refusal of the whole
                    // observation, whatever else the editor reported.
                    None => return Err(error),
                },
            }
        }
        if let Some(mut identity) = unsupported {
            identity.kicad_version = Some(version.full_version.clone());
            let reason = identity.to_string();
            let mut capabilities = editor_capabilities(editor, version, false);
            for capability in [
                &mut capabilities.observe_documents,
                &mut capabilities.read_selection,
                &mut capabilities.mutate_selection,
                &mut capabilities.cross_probe,
            ] {
                capability.reason = Some(reason.clone());
            }
            return Ok(IpcEditorObservation {
                editor,
                addressable: false,
                documents: Vec::new(),
                capabilities,
                unavailable_reason: Some(reason),
            });
        }
        Ok(IpcEditorObservation {
            editor,
            addressable: true,
            documents: observed,
            capabilities: editor_capabilities(editor, version, true),
            unavailable_reason: None,
        })
    }

    /// Get the list of open documents (boards).
    pub fn get_open_documents(&self) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        self.get_open_documents_for(IpcEditorKind::Pcb)
    }

    /// Resolve the filenames of every open PCB document, including relative
    /// document identifiers whose project specifier supplies the directory.
    pub fn get_open_board_paths(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .get_open_documents()?
            .iter()
            .filter_map(board_document_path)
            .collect())
    }

    /// Get the uniquely targeted PCB document for generic board helpers.
    ///
    /// Once [`Self::find_open_board`] binds a requested board, this re-observes
    /// the open-document set and carries the same typed target forward. It
    /// never substitutes the first board in KiCad's list.
    fn get_board_document(&self) -> Result<kiapi::common::types::DocumentSpecifier> {
        let docs = self.get_open_documents()?;
        let bound = self
            .bound_board
            .lock()
            .map_err(|_| anyhow::anyhow!("bound board target lock is poisoned"))?
            .clone();

        if let Some(bound) = bound {
            return match select_requested_board(&docs, &bound.requested) {
                Ok(document) => {
                    self.bind_board(bound.requested, document.clone())?;
                    Ok(document)
                }
                Err(
                    error @ (BoardTargetError::AmbiguousDocument { .. }
                    | BoardTargetError::UnresolvedDocumentIdentities { .. }),
                ) => Err(anyhow::Error::new(error)),
                Err(_) => Err(anyhow::Error::new(BoardTargetError::StaleDocument {
                    requested: display_path(&bound.requested),
                    previously_bound: board_document_label(&bound.document),
                    open_documents: board_document_labels(&docs),
                })),
            };
        }

        match docs.as_slice() {
            [] => Err(anyhow::Error::new(BoardTargetError::NoOpenDocuments {
                requested: "<unspecified>".to_string(),
            })),
            [document] => {
                let path = board_document_identity(document).map_err(|reason| {
                    anyhow::Error::new(BoardTargetError::UnresolvedDocumentIdentities {
                        requested: "<unspecified>".to_string(),
                        reasons: vec![reason],
                    })
                })?;
                self.bind_board(path, document.clone())?;
                Ok(document.clone())
            }
            _ => Err(anyhow::Error::new(BoardTargetError::AmbiguousDocument {
                requested: "<unspecified>".to_string(),
                candidates: board_document_labels(&docs),
            })),
        }
    }

    /// Find the open document matching `requested`, so a path-bearing MCP
    /// request operates on the board it names — not whichever board happens
    /// to be first in KiCad's open-document list. Live verification caught
    /// exactly this: with the user's own project focused and the target
    /// board open behind it, first-document targeting either fails or, worse,
    /// would mutate the wrong board.
    pub fn find_open_board(
        &self,
        requested: &Path,
    ) -> Result<kiapi::common::types::DocumentSpecifier> {
        let docs = self.get_open_documents()?;
        let document = select_requested_board(&docs, requested).map_err(anyhow::Error::new)?;
        self.bind_board(requested.to_path_buf(), document.clone())?;
        Ok(document)
    }

    fn bind_board(
        &self,
        requested: PathBuf,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<()> {
        let mut bound = self
            .bound_board
            .lock()
            .map_err(|_| anyhow::anyhow!("bound board target lock is poisoned"))?;
        if let Some(previous) = bound.as_ref() {
            if previous.document != document {
                return Err(anyhow::Error::new(BoardTargetError::StaleDocument {
                    requested: display_path(&requested),
                    previously_bound: board_document_label(&previous.document),
                    open_documents: vec![board_document_label(&document)],
                }));
            }
        }
        *bound = Some(BoundBoardTarget {
            requested,
            document,
        });
        Ok(())
    }

    /// Fail closed unless the requested board is open in the IPC session.
    pub fn ensure_board_is_active(&self, requested: &Path) -> Result<()> {
        self.find_open_board(requested).map(|_| ())
    }

    /// Serialize the first open PCB through KiCad itself.
    ///
    /// This is a read-only IPC snapshot. It deliberately does not read the
    /// on-disk file, which may lag behind unsaved editor state.
    pub fn save_document_to_string(&self) -> Result<String> {
        self.save_document_to_string_in(self.get_board_document()?)
    }

    /// As [`Self::save_document_to_string`], targeting one proven-open board.
    pub fn save_document_to_string_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<String> {
        let command = kiapi::common::commands::SaveDocumentToString {
            document: Some(document),
        };
        let response = unpack_required::<kiapi::common::commands::SavedDocumentResponse>(
            self.send_command(&command, "kiapi.common.commands.SaveDocumentToString")?,
            "SaveDocumentToString",
        )?;
        if response.contents.is_empty() {
            anyhow::bail!("KiCad returned an empty PCB snapshot");
        }
        Ok(response.contents)
    }

    /// Get all nets on the board.
    pub fn get_nets(&self) -> Result<Vec<IpcNet>> {
        self.get_nets_in(self.get_board_document()?)
    }

    /// As [`Self::get_nets`], targeting a specific open document.
    /// An explicit empty list is valid; an absent response is unavailable evidence.
    pub fn get_nets_in(&self, doc: kiapi::common::types::DocumentSpecifier) -> Result<Vec<IpcNet>> {
        let cmd = kiapi::board::commands::GetNets {
            board: Some(doc),
            netclass_filter: vec![],
        };
        let resp: kiapi::board::commands::NetsResponse = unpack_typed(
            self.send_command(&cmd, "kiapi.board.commands.GetNets")?,
            "GetNets",
            "kiapi.board.commands.NetsResponse",
        )?;
        Ok(resp
            .nets
            .iter()
            .map(|n| IpcNet {
                name: n.name.clone(),
                netcode: n.code.as_ref().map(|c| c.value).unwrap_or(0),
            })
            .collect())
    }

    /// Compatibility alias for [`Self::get_nets_in`], which also requires a response.
    pub fn get_nets_required_in(
        &self,
        doc: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcNet>> {
        self.get_nets_in(doc)
    }

    /// Return the effective merged routing rules for every connected net in
    /// one open board.
    ///
    /// KiCad performs the class-priority merge. Copperpour preserves missing
    /// protobuf values as `None` so callers can fail closed.
    pub fn get_effective_routing_rules_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEffectiveRoutingRules> {
        let nets = self.get_nets_in(document)?;
        if nets.is_empty() {
            return Ok(IpcEffectiveRoutingRules::new());
        }
        let command = kiapi::board::commands::GetNetClassForNets {
            net: nets
                .iter()
                .map(|net| kiapi::board::types::Net {
                    code: Some(kiapi::board::types::NetCode { value: net.netcode }),
                    name: net.name.clone(),
                })
                .collect(),
        };
        let response = unpack_required::<kiapi::board::commands::NetClassForNetsResponse>(
            self.send_command(&command, "kiapi.board.commands.GetNetClassForNets")?,
            "GetNetClassForNets",
        )?;

        let mut rules = IpcEffectiveRoutingRules::new();
        for net in nets.into_iter().filter(|net| !net.name.is_empty()) {
            let class = response.classes.get(&net.name).with_context(|| {
                format!(
                    "KiCad returned no effective netclass for net '{}'",
                    net.name
                )
            })?;
            let board = class.board.as_ref();
            let via_stack = board.and_then(|settings| settings.via_stack.as_ref());
            let via_diameter_mm = via_stack.and_then(|stack| {
                stack
                    .copper_layers
                    .iter()
                    .filter_map(|layer| layer.size.as_ref())
                    .map(|size| nm_to_mm(size.x_nm.max(size.y_nm)))
                    .filter(|diameter| *diameter > 0.0)
                    .reduce(f64::max)
            });
            let via_drill_mm = via_stack
                .and_then(|stack| stack.drill.as_ref())
                .and_then(|drill| drill.diameter.as_ref())
                .map(|diameter| nm_to_mm(diameter.x_nm.max(diameter.y_nm)))
                .filter(|diameter| *diameter > 0.0);
            let class_name = if class.name.is_empty() {
                class.constituents.join("+")
            } else {
                class.name.clone()
            };
            rules.insert(
                net.name,
                IpcRoutingRules {
                    class_name,
                    constituents: class.constituents.clone(),
                    track_width_mm: board
                        .and_then(|settings| settings.track_width.as_ref())
                        .map(|distance| nm_to_mm(distance.value_nm))
                        .filter(|value| *value > 0.0),
                    clearance_mm: board
                        .and_then(|settings| settings.clearance.as_ref())
                        .map(|distance| nm_to_mm(distance.value_nm))
                        .filter(|value| *value >= 0.0),
                    via_diameter_mm,
                    via_drill_mm,
                },
            );
        }
        Ok(rules)
    }

    /// Get board items by type.
    pub fn get_items(
        &self,
        item_type: kiapi::common::types::KiCadObjectType,
    ) -> Result<Vec<prost_types::Any>> {
        self.get_items_in(self.get_board_document()?, item_type)
    }

    /// Read native item boxes for an exact document. Missing, duplicated or
    /// unexpected IDs are not geometry evidence (KiCad omits unresolved IDs).
    pub fn get_item_boxes_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: &[String],
    ) -> Result<std::collections::BTreeMap<String, kiapi::common::types::Box2>> {
        let expected: std::collections::BTreeSet<_> = ids.iter().cloned().collect();
        anyhow::ensure!(
            expected.len() == ids.len(),
            "duplicate bounding-box request IDs"
        );
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let command = kiapi::common::commands::GetBoundingBox {
            header: Some(header_for(document)),
            items: ids
                .iter()
                .map(|id| kiapi::common::types::Kiid { value: id.clone() })
                .collect(),
            mode: kiapi::common::commands::BoundingBoxMode::BbmItemOnly as i32,
        };
        let response = unpack_required::<kiapi::common::commands::GetBoundingBoxResponse>(
            self.send_command(&command, "kiapi.common.commands.GetBoundingBox")?,
            "GetBoundingBox",
        )?;
        anyhow::ensure!(
            response.items.len() == ids.len() && response.boxes.len() == ids.len(),
            "incomplete native bounding-box response"
        );
        let mut boxes = std::collections::BTreeMap::new();
        for (id, bounds) in response.items.into_iter().zip(response.boxes) {
            anyhow::ensure!(
                expected.contains(&id.value),
                "unexpected bounding-box ID {}",
                id.value
            );
            let size = bounds.size.as_ref().context("bounding box missing size")?;
            anyhow::ensure!(
                bounds.position.is_some() && size.x_nm >= 0 && size.y_nm >= 0,
                "invalid native bounding box"
            );
            anyhow::ensure!(
                boxes.insert(id.value, bounds).is_none(),
                "duplicate native bounding-box ID"
            );
        }
        Ok(boxes)
    }

    /// As [`Self::get_items`], targeting a specific open document.
    pub fn get_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_type: kiapi::common::types::KiCadObjectType,
    ) -> Result<Vec<prost_types::Any>> {
        self.get_items_of_types_in(document, &[item_type])
    }

    /// Fetch a complete typed item inventory. A missing or unrelated
    /// response is not evidence that the board has no items of this type.
    pub fn get_footprints_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<prost_types::Any>> {
        let reply = self.get_items_response_in(
            document.clone(),
            &[kiapi::common::types::KiCadObjectType::KotPcbFootprint],
        )?;
        let response: kiapi::common::commands::GetItemsResponse =
            unpack_typed(reply, "GetItems", "kiapi.common.commands.GetItemsResponse")?;
        ensure_item_request_ok(response.status, "item retrieval")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(&document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItems response names a different board"
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &response.items {
            anyhow::ensure!(
                crate::builders::any_is(item, "kiapi.board.types.FootprintInstance"),
                "unexpected footprint inventory item type {}",
                item.type_url,
            );
            let footprint: kiapi::board::types::FootprintInstance = unpack_any(item)?;
            // A missing KIID is diagnosed by the caller when that item is
            // selected. Duplicate IDs make any read by ID ambiguous.
            if let Some(id) = footprint.id.filter(|id| !id.value.is_empty()) {
                anyhow::ensure!(
                    seen.insert(id.value.clone()),
                    "duplicate footprint KIID '{}'",
                    id.value
                );
            }
        }
        Ok(response.items)
    }

    /// As [`Self::get_items_in`], asking for several types at once.
    ///
    /// `GetItems.types` is repeated, and every `send_command` dials a fresh NNG
    /// socket, so one request for four types costs a quarter of what four
    /// requests do against a KiCad that may be mid-refill. Items come back in
    /// KiCad's own order, not grouped by type — callers dispatch on
    /// `type_url`.
    pub fn get_items_of_types_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let response_any = self.get_items_response_in(document, item_types)?;
        if let Some(any) = response_any {
            let resp: kiapi::common::commands::GetItemsResponse = unpack_any(&any)?;
            // Without this a failed request is indistinguishable from an empty
            // board, and one failure now zeroes every type in the batch.
            ensure_item_request_ok(resp.status, "item retrieval")?;
            Ok(resp.items)
        } else {
            Ok(vec![])
        }
    }

    /// As [`Self::get_items_of_types_in`], requiring KiCad's typed
    /// `GetItemsResponse`: a missing or unrelated reply is refused, not read as
    /// a board without such items, while a typed reply with no items is an
    /// empty list. A reply naming another board is refused.
    pub fn get_items_of_types_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let reply = self.get_items_response_in(document.clone(), item_types)?;
        let response: kiapi::common::commands::GetItemsResponse =
            unpack_typed(reply, "GetItems", "kiapi.common.commands.GetItemsResponse")?;
        ensure_item_request_ok(response.status, "item retrieval")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(&document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItems response names a different board"
            );
        }
        Ok(response.items)
    }

    fn get_items_response_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Option<prost_types::Any>> {
        let cmd = kiapi::common::commands::GetItems {
            header: Some(header_for(document)),
            types: item_types.iter().map(|t| *t as i32).collect(),
        };
        self.send_command(&cmd, "kiapi.common.commands.GetItems")
    }

    /// The items of `item_types` copper-connected to the item `id`, as
    /// KiCad's connectivity holds them (`GetConnectedItems`, KiCad 10.0.1+):
    /// its whole copper cluster on its net, the item itself included when it
    /// is of a requested type.
    pub fn get_connected_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        id: &str,
        item_types: &[kiapi::common::types::KiCadObjectType],
    ) -> Result<Vec<prost_types::Any>> {
        let cmd = kiapi::board::commands::GetConnectedItems {
            header: Some(header_for(document)),
            items: vec![kiapi::common::types::Kiid {
                value: id.to_string(),
            }],
            types: item_types.iter().map(|t| *t as i32).collect(),
        };
        // No reply, or another message, is not an empty cluster.
        let response = unpack_typed::<kiapi::common::commands::GetItemsResponse>(
            self.send_command(&cmd, "kiapi.board.commands.GetConnectedItems")?,
            "GetConnectedItems",
            "kiapi.common.commands.GetItemsResponse",
        )?;
        ensure_item_request_ok(response.status, "connected item retrieval")?;
        Ok(response.items)
    }

    fn read_item_inventory<M: Message + Default>(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        expected: &str,
        kiid: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
    ) -> Result<std::collections::BTreeMap<String, M>> {
        Ok(self
            .read_item_inventory_in_order(document, kind, expected, kiid)?
            .into_iter()
            .collect())
    }

    /// Read typed items in KiCad's order, rejecting invalid or ambiguous replies.
    pub fn read_item_inventory_in_order<M: Message + Default>(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        expected: &str,
        kiid: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
    ) -> Result<Vec<(String, M)>> {
        let reply = self.get_items_response_in(document.clone(), &[kind])?;
        let response: kiapi::common::commands::GetItemsResponse =
            unpack_typed(reply, "GetItems", "kiapi.common.commands.GetItemsResponse")?;
        ensure_item_request_ok(response.status, "item retrieval")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                &observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItems response names a different board"
            );
        }
        let mut inventory = Vec::with_capacity(response.items.len());
        let mut ids = std::collections::BTreeSet::new();
        for item in response.items {
            anyhow::ensure!(
                crate::builders::any_is(&item, expected),
                "unexpected inventory item type {}",
                item.type_url
            );
            let item = unpack_any(&item)?;
            let id = kiid(&item)
                .map(|id| id.value.as_str())
                .filter(|id| !id.is_empty())
                .with_context(|| format!("{expected} has no readable KIID"))?;
            let id = id.to_owned();
            anyhow::ensure!(ids.insert(id.clone()), "duplicate KIID '{id}' in inventory");
            inventory.push((id, item));
        }
        Ok(inventory)
    }

    /// The items carrying `ids` on one exact open board, as KiCad holds
    /// them, through `GetItemsById`.
    ///
    /// KiCad leaves out an ID it cannot resolve. When it resolves none of
    /// them it refuses the request instead of answering with an empty list
    /// ([`GET_ITEMS_BY_ID_NONE_FOUND`]); that one answer is returned as an
    /// empty list, because it is KiCad saying none of these items exist.
    /// Every other refusal stays an error: a read that failed says nothing
    /// about whether the items are there. An empty `ids` sends nothing.
    /// Callers check the returned items against what they asked for. A reply
    /// whose header names another board is refused.
    pub fn get_items_by_id_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: &[String],
    ) -> Result<Vec<prost_types::Any>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let cmd = kiapi::common::commands::GetItemsById {
            header: Some(header_for(document.clone())),
            items: ids
                .iter()
                .map(|id| kiapi::common::types::Kiid { value: id.clone() })
                .collect(),
        };
        let response = match self.send_command(&cmd, "kiapi.common.commands.GetItemsById") {
            Ok(response) => response,
            Err(error)
                if ApiStatusError::from_error(&error).is_some_and(|status| {
                    status.code == kiapi::common::ApiStatusCode::AsBadRequest as i32
                        && status.message == GET_ITEMS_BY_ID_NONE_FOUND
                }) =>
            {
                return Ok(Vec::new())
            }
            Err(error) => return Err(error),
        };
        let response =
            unpack_required::<kiapi::common::commands::GetItemsResponse>(response, "GetItemsById")?;
        ensure_item_request_ok(response.status, "item lookup")?;
        if let Some(observed) = response.header.and_then(|header| header.document) {
            anyhow::ensure!(
                observed == document
                    || matches!(
                        (board_document_path(&observed), board_document_path(&document)),
                        (Some(observed), Some(expected)) if observed == expected
                    ),
                "GetItemsById response names a different board"
            );
        }
        Ok(response.items)
    }

    /// List all footprints on the board.
    pub fn list_footprints(&self) -> Result<Vec<IpcFootprint>> {
        self.list_footprints_in(self.get_board_document()?)
    }

    /// As [`Self::list_footprints`], targeting a specific open document.
    pub fn list_footprints_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcFootprint>> {
        self.read_footprints_in(document, None)
    }

    fn read_footprints_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        created_id: Option<&str>,
    ) -> Result<Vec<IpcFootprint>> {
        let kind = kiapi::common::types::KiCadObjectType::KotPcbFootprint;
        let items: Vec<kiapi::board::types::FootprintInstance> = if let Some(id) = created_id {
            let mut inventory = self.read_item_inventory(
                &document,
                kind,
                "kiapi.board.types.FootprintInstance",
                |fp: &kiapi::board::types::FootprintInstance| fp.id.as_ref(),
            )?;
            vec![inventory
                .remove(id)
                .context("readback does not list the created footprint KIID")?]
        } else {
            self.get_items_in(document, kind)?
                .into_iter()
                .filter_map(|item| unpack_any(&item).ok())
                .collect()
        };
        let mut footprints = Vec::new();
        for fp in items {
            anyhow::ensure!(
                created_id.is_none() || fp.position.is_some(),
                "footprint has no readable position"
            );
            anyhow::ensure!(
                created_id.is_none() || fp.orientation.is_some(),
                "footprint has no readable orientation"
            );
            footprints.push(Self::ipc_footprint(&fp));
        }
        Ok(footprints)
    }

    /// A placed footprint as `list_footprints` reports it.
    fn ipc_footprint(fp: &kiapi::board::types::FootprintInstance) -> IpcFootprint {
        let pos = fp.position.as_ref();
        let ref_text = fp
            .reference_field
            .as_ref()
            .and_then(|f| f.text.as_ref())
            .and_then(|bt| bt.text.as_ref())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let val_text = fp
            .value_field
            .as_ref()
            .and_then(|f| f.text.as_ref())
            .and_then(|bt| bt.text.as_ref())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let lib_id = fp
            .definition
            .as_ref()
            .and_then(|d| d.id.as_ref())
            .map(|id| format!("{}:{}", id.library_nickname, id.entry_name))
            .unwrap_or_default();
        IpcFootprint {
            kiid: text_edit::footprint_kiid(fp),
            reference: ref_text,
            value: val_text,
            footprint: lib_id,
            position: IpcVector2 {
                x: pos.map(|p| nm_to_mm(p.x_nm)).unwrap_or(0.0),
                y: pos.map(|p| nm_to_mm(p.y_nm)).unwrap_or(0.0),
            },
            rotation: fp
                .orientation
                .as_ref()
                .map(|a| a.value_degrees)
                .unwrap_or(0.0),
            layer: layer_enum_to_name(fp.layer).to_string(),
        }
    }

    /// Create items on the board.
    ///
    /// `created_items` is documented as the status of each item *to be*
    /// created: a rejected item still occupies a result slot (with e.g.
    /// `ISC_INVALID_DATA` and no item attached), so counting the vector's
    /// length would report phantom successes. Only results whose status is
    /// `ISC_OK` — or whose status was left at the protobuf default while an
    /// item came back, since proto3 cannot distinguish "unset" from an
    /// explicit `ISC_UNKNOWN` — count as created; anything else fails with
    /// KiCad's own per-item reasons. (Outcome semantics follow emolitor's
    /// PR #66.)
    pub fn create_items(&self, items: Vec<prost_types::Any>) -> Result<()> {
        self.create_items_in(self.get_board_document()?, items)
    }

    /// As [`Self::create_items`], handing back the items KiCad actually
    /// created. Their `id` is the only place a caller can learn the KIID KiCad
    /// assigned, since the request carries none.
    pub fn create_items_returning(
        &self,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<prost_types::Any>> {
        self.create_items_in_returning(self.get_board_document()?, items)
    }

    /// As [`Self::create_items`], targeting a specific open document.
    pub fn create_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<()> {
        self.create_items_in_returning(document, items).map(|_| ())
    }

    /// The shared body of [`Self::create_items_in`], returning the created
    /// items rather than discarding them.
    pub fn create_items_in_returning(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<prost_types::Any>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let expected_count = items.len();
        let header = header_for(document);
        let cmd = kiapi::common::commands::CreateItems {
            header: Some(header),
            items,
            container: None,
        };
        let reply = self.send_command(&cmd, "kiapi.common.commands.CreateItems")?;
        // Decodable bytes alone are not evidence of a create refusal. Keep the
        // existing accept/refuse decision, but only attribute typed rows to this reply.
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.CreateItemsResponse")
        });
        let response =
            unpack_required::<kiapi::common::commands::CreateItemsResponse>(reply, "CreateItems")?;
        ensure_item_request_ok(response.status, "item creation")?;
        if response.created_items.is_empty() {
            // KiCad 10.0's observed behaviour for a request it ignores: an
            // IRS_OK response carrying no per-item results at all.
            anyhow::bail!(
                "KiCad created no items: the CreateItems response carried no items at all \
                 ({expected_count} requested)"
            );
        }
        let mut created = 0usize;
        let mut created_items = Vec::new();
        let mut rejections = Vec::new();
        let mut rejected_items = Vec::new();
        for (index, result) in response.created_items.iter().enumerate() {
            let (code, is_created) = creation_outcome(result);
            if is_created {
                created += 1;
                // An IscOk result may omit the echoed item. The create
                // acknowledgement still counts it; callers that verify the
                // assigned KIID must check the returned items separately.
                if let Some(item) = result.item.clone() {
                    created_items.push(item);
                }
            } else {
                if let Some(status) = result
                    .status
                    .as_ref()
                    .filter(|_| code != kiapi::common::commands::ItemStatusCode::IscUnknown)
                {
                    rejected_items.push(CreateItemRejection {
                        reply_index: index,
                        status: code,
                        error_message: status.error_message.clone(),
                    });
                }
                let message = result
                    .status
                    .as_ref()
                    .map(|status| status.error_message.as_str())
                    .filter(|message| !message.is_empty())
                    .unwrap_or("no error message");
                rejections.push(format!("item {index}: {} ({message})", code.as_str_name()));
            }
        }
        if created != expected_count {
            let diagnostic = format!(
                "KiCad created {created} of {expected_count} requested items{}{}",
                if rejections.is_empty() { "" } else { ": " },
                rejections.join("; ")
            );
            if !exact_type || rejected_items.is_empty() {
                anyhow::bail!(diagnostic);
            }
            return Err(ItemRejection::Create {
                requested_count: expected_count,
                reported_created_count: created,
                rejected_items,
                diagnostic,
            }
            .into());
        }
        Ok(created_items)
    }

    /// As [`Self::create_items_in_returning`], reporting what KiCad did with
    /// each item instead of failing when it refused some of them.
    ///
    /// KiCad answers `CreateItems` per item, in request order, and creates the
    /// items it accepts even when it refuses others, so a caller that must
    /// undo a partial batch needs the KIIDs of the ones it did create. The
    /// results come back one per requested item, in that order; a response
    /// that does not carry exactly one result per item cannot be matched to
    /// the request and is an error. Inside an explicit commit the created
    /// items are staged, not yet on the board.
    pub fn create_items_in_reporting(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        items: Vec<prost_types::Any>,
    ) -> Result<Vec<IpcItemCreation>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let expected_count = items.len();
        let cmd = kiapi::common::commands::CreateItems {
            header: Some(header_for(document)),
            items,
            container: None,
        };
        let response = unpack_required::<kiapi::common::commands::CreateItemsResponse>(
            self.send_command(&cmd, "kiapi.common.commands.CreateItems")?,
            "CreateItems",
        )?;
        ensure_item_request_ok(response.status, "item creation")?;
        if response.created_items.len() != expected_count {
            anyhow::bail!(
                "KiCad answered {} per-item results for {expected_count} requested items, so \
                 its answer cannot be matched to the request",
                response.created_items.len()
            );
        }
        Ok(response
            .created_items
            .into_iter()
            .map(|result| {
                let (code, created) = creation_outcome(&result);
                IpcItemCreation {
                    status: code.as_str_name().to_string(),
                    error_message: result
                        .status
                        .map(|status| status.error_message)
                        .unwrap_or_default(),
                    created,
                    item: result.item,
                }
            })
            .collect())
    }

    /// Update existing items by KIID. Generic wrapper mirroring create_items/delete_items;
    /// each `Any` must be a fully-formed board item with an existing `id` populated.
    pub fn update_items(&self, items: Vec<prost_types::Any>) -> Result<()> {
        self.update_items_in(self.get_board_document()?, items)
    }

    /// As [`Self::update_items`], targeting a specific open document.
    ///
    /// A footprint among `items` goes out with each outline whose last point
    /// repeats its first marked open ([`keep_repeated_closing_points`]), so a
    /// move, rotation or any other update that resends a whole footprint
    /// keeps the polygons it did not edit (#1326).
    pub fn update_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        mut items: Vec<prost_types::Any>,
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        keep_repeated_closing_points(&mut items);
        let expected_count = items.len();
        let header = header_for(document);
        let cmd = kiapi::common::commands::UpdateItems {
            header: Some(header),
            items,
        };
        let response = unpack_required::<kiapi::common::commands::UpdateItemsResponse>(
            self.send_command(&cmd, "kiapi.common.commands.UpdateItems")?,
            "UpdateItems",
        )?;
        ensure_item_request_ok(response.status, "item update")?;
        if response.updated_items.len() != expected_count {
            anyhow::bail!(
                "KiCad returned {} update results for {} requested items",
                response.updated_items.len(),
                expected_count
            );
        }
        for result in response.updated_items {
            let Some(status) = result.status else {
                anyhow::bail!("KiCad returned an update result without item status");
            };
            use kiapi::common::commands::ItemStatusCode;
            match ItemStatusCode::try_from(status.code) {
                Ok(ItemStatusCode::IscOk) => {}
                Ok(ItemStatusCode::IscUnknown) | Err(_) => {
                    anyhow::bail!(
                        "KiCad item update failed: {} (ISC_UNKNOWN)",
                        status.error_message
                    );
                }
                Ok(code) => {
                    return Err(ItemStatusError {
                        code_name: Some(code.as_str_name()),
                        message: format!(
                            "KiCad item update failed: {} ({})",
                            status.error_message,
                            code.as_str_name()
                        ),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    /// Delete items by KIID.
    pub fn delete_items(&self, ids: Vec<String>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.delete_items_in(self.get_board_document()?, ids)
    }

    /// As [`Self::delete_items`], targeting a specific open document — so a
    /// path-bearing request deletes from the board it names, not from whichever
    /// board KiCad lists first.
    pub fn delete_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        ids: Vec<String>,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let expected_count = ids.len();
        let mut expected_ids = ids
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        if expected_ids.len() != expected_count {
            anyhow::bail!("delete request contains duplicate item identifiers");
        }
        let header = header_for(document);
        let cmd = kiapi::common::commands::DeleteItems {
            header: Some(header),
            item_ids: ids
                .iter()
                .map(|id| kiapi::common::types::Kiid { value: id.clone() })
                .collect(),
        };
        let reply = self.send_command(&cmd, "kiapi.common.commands.DeleteItems")?;
        // As for CreateItems, the type only gates how we report an existing failure.
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.DeleteItemsResponse")
        });
        let response =
            unpack_required::<kiapi::common::commands::DeleteItemsResponse>(reply, "DeleteItems")?;
        ensure_item_request_ok(response.status, "item deletion")?;
        // KiCad before 10.0.7 builds per-item results in
        // API_HANDLER_EDITOR::handleDeleteItems and then never attaches them
        // to the response, so `deleted_items` comes back empty on every
        // successful delete. Treating that as failure made delete_component
        // report "0 deletion results" for deletions that had in fact happened
        // (#116). An empty list carries no information either way, so callers
        // that need certainty verify the item is gone. KiCad 10.0.7 and later
        // return one result per requested item (KiCad 77e2d53da2;
        // common/api/api_handler_editor.cpp at 10.0.8), and a non-empty list
        // is validated strictly below.
        if response.deleted_items.is_empty() {
            return Ok(());
        }
        let mut first_failure = (response.deleted_items.len() != expected_count).then(|| {
            format!(
                "KiCad returned {} deletion results for {} requested items",
                response.deleted_items.len(),
                expected_count
            )
        });
        use kiapi::common::commands::ItemDeletionStatus;
        let mut rejected_items = Vec::new();
        let mut reported_deleted_kiids = Vec::new();
        let mut unclassified_kiids = Vec::new();
        for result in response.deleted_items {
            let status = result.status();
            let Some(id) = result.id.map(|id| id.value) else {
                first_failure.get_or_insert_with(|| {
                    "KiCad returned a deletion result without an item identifier".into()
                });
                continue;
            };
            if !expected_ids.remove(&id) {
                first_failure.get_or_insert_with(|| {
                    format!("KiCad returned a deletion result for unexpected item '{id}'")
                });
                continue;
            }
            if status != ItemDeletionStatus::IdsOk {
                first_failure.get_or_insert_with(|| {
                    format!(
                        "KiCad failed to delete item '{id}': {}",
                        status.as_str_name()
                    )
                });
            }
            match status {
                ItemDeletionStatus::IdsOk => reported_deleted_kiids.push(id),
                ItemDeletionStatus::IdsUnknown => unclassified_kiids.push(id),
                _ => rejected_items.push(DeleteItemRejection { kiid: id, status }),
            }
        }
        if let Some(diagnostic) = first_failure {
            if !exact_type || rejected_items.is_empty() {
                anyhow::bail!(diagnostic);
            }
            let mut unreported_kiids: Vec<_> = expected_ids.into_iter().collect();
            unreported_kiids.sort_unstable();
            return Err(ItemRejection::Delete {
                reported_deleted_kiids,
                rejected_items,
                unclassified_kiids,
                unreported_kiids,
                diagnostic,
            }
            .into());
        }
        Ok(())
    }

    /// Refill zones on the board.
    pub fn refill_zones(&self) -> Result<()> {
        let doc = self.get_board_document()?;
        self.refill_zones_in(doc)
    }

    /// As [`Self::refill_zones`], targeting a specific open document.
    pub fn refill_zones_in(&self, document: kiapi::common::types::DocumentSpecifier) -> Result<()> {
        let cmd = kiapi::board::commands::RefillZones {
            board: Some(document),
            zones: vec![],
        };
        self.send_command(&cmd, "kiapi.board.commands.RefillZones")?;
        Ok(())
    }

    /// Wait for the bound board to accept reads after an asynchronous operation.
    /// Only KiCad's explicit AS_BUSY response is retried; mutations are never replayed.
    ///
    /// The probe is a `GetItems`: in KiCad 10.0.8 `GetOpenDocuments` never
    /// answers AS_BUSY, only commands that run `checkForBusy()` do (`GetItems`,
    /// `SaveDocument`, `RefillZones`). A probe through the document lookup
    /// alone ended the wait while a zone refill was still running, and the
    /// `SaveDocument` after it failed with AS_BUSY. Dimensions are asked for
    /// because a board has few of them, so the probe stays cheap.
    pub fn wait_for_board_ready(&self, timeout: std::time::Duration) -> Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let probe = self.get_board_document().and_then(|document| {
                self.get_items_of_types_in(
                    document,
                    &[kiapi::common::types::KiCadObjectType::KotPcbDimension],
                )
            });
            match probe {
                Ok(_) => return Ok(()),
                Err(error) => {
                    let busy = ApiStatusError::from_error(&error).is_some_and(|status| {
                        status.code == kiapi::common::ApiStatusCode::AsBusy as i32
                    });
                    if !busy || std::time::Instant::now() >= deadline {
                        return Err(error.context("board readiness could not be established"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }

    /// Save the open board document, waiting up to
    /// [`SAVE_DOCUMENT_RECV_TIMEOUT`] for KiCad to finish writing it.
    pub fn save_board(&self) -> Result<()> {
        let doc = self.get_board_document()?;
        let cmd = kiapi::common::commands::SaveDocument {
            document: Some(doc),
        };
        // As a deadline, so NNG's request timer, which resends after 60 s by
        // default, cannot send the save a second time while KiCad writes.
        self.send_command_with_deadline(
            &cmd,
            "kiapi.common.commands.SaveDocument",
            SAVE_DOCUMENT_RECV_TIMEOUT,
            Some(std::time::Instant::now() + SAVE_DOCUMENT_RECV_TIMEOUT),
        )?;
        Ok(())
    }

    /// The document header for `BeginCommit`/`EndCommit`: the board this
    /// client has bound. KiCad 10.0.7 added the field, and KiCad 10.0.8
    /// refuses a commit without it while more than one editor is open, for
    /// example the schematic and the board in one project
    /// (`rejectIfMultipleEditors` in `common/api/api_handler_editor.cpp`).
    /// The binding is reused rather than looked up again, so a commit costs
    /// no extra round trip. A client that has bound no board sends none,
    /// which KiCad still accepts while only one editor is open.
    fn commit_header(&self) -> Option<kiapi::common::types::ItemHeader> {
        self.bound_board
            .lock()
            .ok()?
            .as_ref()
            .map(|bound| header_for(bound.document.clone()))
    }

    /// Begin a commit (undo group).
    pub fn begin_commit(&self) -> Result<String> {
        self.begin_commit_with_reply_policy(false)
    }

    fn begin_commit_with_reply_policy(&self, checked: bool) -> Result<String> {
        let cmd = kiapi::common::commands::BeginCommit {
            header: self.commit_header(),
        };
        let response_any = self.send_command(&cmd, "kiapi.common.commands.BeginCommit")?;
        let decode_id = || -> Result<String> {
            let response: kiapi::common::commands::BeginCommitResponse = if checked {
                unpack_typed(
                    response_any,
                    "BeginCommit",
                    "kiapi.common.commands.BeginCommitResponse",
                )?
            } else {
                unpack_required(response_any, "BeginCommit")?
            };
            let id = response
                .id
                .context("KiCad returned BeginCommit without a commit identifier")?
                .value;
            anyhow::ensure!(!id.is_empty(), "KiCad returned an empty commit identifier");
            Ok(id)
        };
        if checked {
            decode_id().map_err(|error| {
                IpcOutcomeUnknown {
                    command: "BeginCommit".to_string(),
                    reason: format!("{error:#}"),
                }
                .into()
            })
        } else {
            decode_id()
        }
    }

    /// End a commit (push or drop).
    pub fn end_commit(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        self.end_commit_with_reply_evidence(commit_id, action, message)
            .map(|_| ())
    }

    fn end_commit_with_reply_evidence(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<bool> {
        let reply = self.end_commit_reply(commit_id, action, message)?;
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.EndCommitResponse")
        });
        let _: kiapi::common::commands::EndCommitResponse = unpack_required(reply, "EndCommit")?;
        Ok(exact_type)
    }

    fn end_commit_reply(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<Option<prost_types::Any>> {
        let cmd = kiapi::common::commands::EndCommit {
            id: Some(kiapi::common::types::Kiid {
                value: commit_id.to_string(),
            }),
            action: action as i32,
            message: message.to_string(),
            header: self.commit_header(),
        };
        self.send_command(&cmd, "kiapi.common.commands.EndCommit")
    }

    fn end_commit_checked(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        let reply = self.end_commit_reply(commit_id, action, message)?;
        let _: kiapi::common::commands::EndCommitResponse = unpack_typed(
            reply,
            "EndCommit",
            "kiapi.common.commands.EndCommitResponse",
        )
        .map_err(|error| IpcOutcomeUnknown {
            command: "EndCommit".to_string(),
            reason: format!("commit {commit_id}: {error:#}"),
        })?;
        Ok(())
    }

    /// Push (commit) changes.
    pub fn push_commit(&self, commit_id: &str, description: &str) -> Result<()> {
        self.end_commit(
            commit_id,
            kiapi::common::commands::CommitAction::CmaCommit,
            description,
        )
    }

    /// Drop (rollback) changes.
    pub fn drop_commit(&self, commit_id: &str) -> Result<()> {
        self.end_commit(
            commit_id,
            kiapi::common::commands::CommitAction::CmaDrop,
            "",
        )
    }

    /// Run a multi-step mutation as one KiCad undo transaction.
    ///
    /// Confirmed failures trigger a best-effort drop. An unknown delivered
    /// request does not: a blind drop can race an unfinished mutation or a
    /// commit that was already published. The caller must reconcile live state.
    pub fn run_commit<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_with_reply_policy(description, operation, false)
    }

    /// As `run_commit`, requiring typed publish and drop evidence. An
    /// accepted publish whose reply cannot be decoded may have landed.
    pub fn run_commit_checked<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_with_reply_policy(description, operation, true)
    }

    fn run_commit_with_reply_policy<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        checked: bool,
    ) -> Result<T> {
        let commit_id = self.begin_commit_with_reply_policy(checked)?;
        use kiapi::common::commands::CommitAction::{CmaCommit, CmaDrop};
        let finish = |action, message| {
            if checked {
                self.end_commit_checked(&commit_id, action, message)
                    .map(|()| true)
            } else {
                self.end_commit_with_reply_evidence(&commit_id, action, message)
            }
        };
        let operation_result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        match operation_result {
            Err(panic) => {
                if let Err(rollback_error) = finish(CmaDrop, "") {
                    return Err(anyhow::Error::new(IpcOutcomeUnknown {
                        command: "EndCommit".to_string(),
                        reason: format!("commit {commit_id}: batch panicked and rollback failed ({rollback_error:#})"),
                    }));
                }
                std::panic::resume_unwind(panic)
            }
            Ok(Ok(value)) => {
                if let Err(commit_error) = finish(CmaCommit, description) {
                    if commit_error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                        return Err(commit_error).context(format!(
                            "publish outcome unknown for commit {commit_id}; no blind rollback attempted"
                        ));
                    }
                    let rollback_error = finish(CmaDrop, "").err();
                    if let Some(rollback_error) = rollback_error {
                        return Err(commit_error.context(IpcOutcomeUnknown {
                            command: "EndCommit".to_string(),
                            reason: format!("commit {commit_id}: publish failed; rollback also failed ({rollback_error:#})"),
                        }));
                    }
                    return Err(commit_error)
                        .context("failed to publish KiCad commit; changes dropped");
                }
                Ok(value)
            }
            Ok(Err(operation_error)) => {
                if operation_error.downcast_ref::<LateReply>().is_some() {
                    return match self.recover_late_batch(&commit_id, checked) {
                        Ok(()) => Err(anyhow::Error::new(IpcBatchRecovered { commit_id })),
                        Err(recovery_error) => Err(operation_error.context(IpcOutcomeUnknown {
                            command: "batch recovery".into(),
                            reason: format!("commit {commit_id}: recovery could not be confirmed ({recovery_error:#})"),
                        })),
                    };
                }
                if operation_error
                    .downcast_ref::<IpcOutcomeUnknown>()
                    .is_some()
                {
                    return Err(operation_error).context(format!(
                        "batch outcome unknown for commit {commit_id}; no blind rollback attempted"
                    ));
                }
                let drop_reply = finish(CmaDrop, "");
                let exact_type = match drop_reply {
                    Ok(exact_type) => exact_type,
                    Err(rollback_error) => return Err(operation_error.context(IpcOutcomeUnknown {
                        command: "EndCommit".to_string(),
                        reason: format!("commit {commit_id}: operation failed; rollback also failed ({rollback_error:#})"),
                    })),
                };
                if operation_error.downcast_ref::<ItemRejection>().is_some() {
                    if !exact_type {
                        return Err(operation_error.context(IpcOutcomeUnknown {
                            command: "EndCommit".into(),
                            reason: format!(
                                "commit {commit_id}: drop reply did not carry an EndCommitResponse"
                            ),
                        }));
                    }
                    return Err(operation_error).context(ItemRejectionDropped { commit_id });
                }
                Err(operation_error).context("KiCad batch failed; changes dropped")
            }
        }
    }

    // ─── PCB Item Operations (real protobuf implementations) ───────────

    /// Resolve a net name to its net code by querying GetNets.
    pub fn resolve_net_code(&self, net_name: &str) -> Result<i32> {
        self.resolve_net_code_in(self.get_board_document()?, net_name)
    }

    /// As [`Self::resolve_net_code`], targeting a specific open document.
    pub fn resolve_net_code_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
    ) -> Result<i32> {
        self.get_nets_in(document)?
            .iter()
            .find(|n| n.name == net_name)
            .map(|n| n.netcode)
            .ok_or_else(|| {
                PreflightRefusal::check_failed(format!("Net '{net_name}' not found on board"))
                    .into()
            })
    }

    /// Find a footprint by reference and return its IpcFootprint + KIID.
    pub fn get_footprint(&self, reference: &str) -> Result<Option<IpcFootprint>> {
        let footprints = self.list_footprints()?;
        Ok(footprints.into_iter().find(|fp| fp.reference == reference))
    }

    /// Read a placed footprint's pads from the open board, or `None` when no
    /// footprint carries `reference`.
    ///
    /// Pads come back in absolute board coordinates, because that is how
    /// KiCad serializes a footprint's children (see the `transform` module) —
    /// the anchor/rotation transform the file path has to apply is already
    /// baked in here.
    pub fn get_footprint_pads_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<Option<Vec<IpcPad>>> {
        let footprints = self
            .read_footprint_inventory_in(document)
            .map_err(|error| {
                if error.downcast_ref::<ItemStatusError>().is_some() {
                    let refusal = PreflightRefusal::check_incomplete(
                        "Cannot read footprint inventory",
                        &error,
                    );
                    return error.context(refusal);
                }
                error
            })?;
        let mut found = None;
        for fp in &footprints {
            let footprint_reference = crate::builders::footprint_reference(fp);
            // An empty reference designates no footprint, even if a caller
            // requests it and the inventory contains an unreferenced footprint.
            if footprint_reference.is_empty() || footprint_reference != reference {
                continue;
            }
            if found.is_some() {
                return Err(PreflightRefusal::new(
                    PreflightCause::DuplicateReference {
                        reference: reference.to_owned(),
                    },
                    format!(
                        "footprint reference '{reference}' appears more than once on the board"
                    ),
                )
                .into());
            }

            let definition = fp
                .definition
                .as_ref()
                .with_context(|| format!("footprint '{reference}' has no definition"))?;
            let mut pads = Vec::new();
            for child in &definition.items {
                if !crate::builders::any_is(child, "kiapi.board.types.Pad") {
                    continue;
                }
                let pad = kiapi::board::types::Pad::decode(child.value.as_slice())
                    .with_context(|| format!("footprint '{reference}' has an unreadable pad"))?;
                let position = pad.position.with_context(|| {
                    format!(
                        "footprint '{reference}' pad '{}' has no position",
                        pad.number
                    )
                })?;
                let layers = pad
                    .pad_stack
                    .as_ref()
                    .map(|stack| {
                        stack
                            .layers
                            .iter()
                            .map(|layer| layer_enum_to_name(*layer).to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                let geometry = pad_geometry(&pad);
                let uuid = kiid_value(pad.id.clone());
                pads.push(IpcPad {
                    uuid: (!uuid.is_empty()).then_some(uuid),
                    number: pad.number,
                    x: nm_to_mm(position.x_nm),
                    y: nm_to_mm(position.y_nm),
                    net: pad.net.map(|net| net.name).unwrap_or_default(),
                    layers,
                    pad_type: pad_type_name(pad.r#type),
                    rotation_deg: geometry.rotation_deg,
                    shape: geometry.shape,
                    size: geometry.size,
                    drill: geometry.drill,
                    copper_layers: geometry.copper_layers,
                });
            }
            found = Some(pads);
        }
        Ok(found)
    }

    /// Each pad's copper outline on `layer` as KiCad computes it
    /// (`GetPadShapeAsPolygon`), in the order of `pad_ids`.
    ///
    /// KiCad answers for a layer a pad has no copper on as well: 10.0.8
    /// returned an SMD pad's F.Cu outline when asked for B.Cu. An outline
    /// coming back therefore says nothing about presence; ask
    /// [`Self::check_padstack_presence_in`] which layers hold copper. Every
    /// pad asked for must be answered exactly once, because a missing outline
    /// is not an empty one.
    pub fn get_pad_shapes_as_polygons_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        pad_ids: &[String],
        layer: kiapi::board::types::BoardLayer,
    ) -> Result<Vec<kiapi::common::types::PolygonWithHoles>> {
        let layer_label = crate::builders::layer_name(layer).unwrap_or(layer.as_str_name());
        let mut by_pad = self.get_answered_pad_shapes_in(document, pad_ids, layer)?;
        pad_ids
            .iter()
            .map(|id| {
                by_pad.remove(id).with_context(|| {
                    format!("KiCad returned no copper outline for pad {id} on {layer_label}")
                })
            })
            .collect()
    }

    /// The copper outlines on `layer` KiCad answered for the pads in
    /// `pad_ids`, keyed by pad KIID: as [`Self::get_pad_shapes_as_polygons_in`],
    /// except that a pad KiCad left out is absent from the map rather than an
    /// error, for a caller that can do without that one outline. A transport
    /// or document failure, a reply pairing pads and outlines unevenly, a pad
    /// answered twice or one not asked for are still errors.
    pub fn get_answered_pad_shapes_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        pad_ids: &[String],
        layer: kiapi::board::types::BoardLayer,
    ) -> Result<std::collections::HashMap<String, kiapi::common::types::PolygonWithHoles>> {
        let mut by_pad = std::collections::HashMap::new();
        if pad_ids.is_empty() {
            return Ok(by_pad);
        }
        let layer_label = crate::builders::layer_name(layer).unwrap_or(layer.as_str_name());
        let command = kiapi::board::commands::GetPadShapeAsPolygon {
            board: Some(document),
            pads: pad_ids
                .iter()
                .map(|id| kiapi::common::types::Kiid { value: id.clone() })
                .collect(),
            layer: layer as i32,
        };
        let response: kiapi::board::commands::PadShapeAsPolygonResponse = unpack_required(
            self.send_command(&command, "kiapi.board.commands.GetPadShapeAsPolygon")?,
            "GetPadShapeAsPolygon",
        )?;
        anyhow::ensure!(
            response.pads.len() == response.polygons.len(),
            "KiCad's pad outlines on {layer_label} pair {} pads with {} outlines",
            response.pads.len(),
            response.polygons.len()
        );
        for (pad, polygon) in response.pads.into_iter().zip(response.polygons) {
            anyhow::ensure!(
                pad_ids.contains(&pad.value),
                "KiCad returned an outline for pad {}, which was not asked for",
                pad.value
            );
            anyhow::ensure!(
                by_pad.insert(pad.value.clone(), polygon).is_none(),
                "KiCad answered pad {} twice for its outline on {layer_label}",
                pad.value
            );
        }
        Ok(by_pad)
    }

    /// Whether each pad or via in `item_ids` has copper on each of `layers`
    /// (`CheckPadstackPresenceOnLayers`), keyed by item KIID and layer.
    ///
    /// KiCad answers only the pairs it finds valid, so a pair it left out is
    /// absent from the map, for the caller to treat as unknown.
    pub fn check_padstack_presence_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        item_ids: &[String],
        layers: &[kiapi::board::types::BoardLayer],
    ) -> Result<std::collections::HashMap<(String, i32), kiapi::board::commands::PadstackPresence>>
    {
        if item_ids.is_empty() || layers.is_empty() {
            return Ok(Default::default());
        }
        let command = kiapi::board::commands::CheckPadstackPresenceOnLayers {
            board: Some(document),
            items: item_ids
                .iter()
                .map(|id| kiapi::common::types::Kiid { value: id.clone() })
                .collect(),
            layers: layers.iter().map(|layer| *layer as i32).collect(),
        };
        let response: kiapi::board::commands::PadstackPresenceResponse = unpack_required(
            self.send_command(
                &command,
                "kiapi.board.commands.CheckPadstackPresenceOnLayers",
            )?,
            "CheckPadstackPresenceOnLayers",
        )?;
        Ok(response
            .entries
            .into_iter()
            .map(|entry| {
                let presence = kiapi::board::commands::PadstackPresence::try_from(entry.presence)
                    .unwrap_or(kiapi::board::commands::PadstackPresence::PspUnknown);
                ((kiid_value(entry.item), entry.layer), presence)
            })
            .collect())
    }

    /// Read the board's graphics — shapes, text, textboxes, and dimensions —
    /// from a specific open document.
    ///
    /// Reference images are not included: KiCad 10's `ReferenceImage` message
    /// is an empty placeholder, so the API cannot name one, let alone identify
    /// it for deletion.
    pub fn get_board_graphics_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcGraphic>> {
        use kiapi::board::types as board;
        use kiapi::common::types::KiCadObjectType as Kot;

        let items = self.get_items_of_types_in(
            document,
            &[
                Kot::KotPcbShape,
                Kot::KotPcbText,
                Kot::KotPcbTextbox,
                Kot::KotPcbDimension,
            ],
        )?;

        let mut graphics = Vec::new();
        for item in &items {
            let graphic = if let Some(shape) =
                decode_as::<board::BoardGraphicShape>(item, "kiapi.board.types.BoardGraphicShape")
            {
                let (kind, origin) = shape_kind_and_origin(shape.shape.as_ref());
                IpcGraphic {
                    uuid: kiid_value(shape.id),
                    kind: kind.to_string(),
                    layer: layer_enum_to_name(shape.layer).to_string(),
                    origin,
                }
            } else if let Some(text) =
                decode_as::<board::BoardText>(item, "kiapi.board.types.BoardText")
            {
                IpcGraphic {
                    uuid: kiid_value(text.id),
                    kind: "text".to_string(),
                    layer: layer_enum_to_name(text.layer).to_string(),
                    origin: text.text.and_then(|t| t.position).map(point_in_mm),
                }
            } else if let Some(textbox) =
                decode_as::<board::BoardTextBox>(item, "kiapi.board.types.BoardTextBox")
            {
                IpcGraphic {
                    uuid: kiid_value(textbox.id),
                    kind: "textbox".to_string(),
                    layer: layer_enum_to_name(textbox.layer).to_string(),
                    origin: textbox.textbox.and_then(|t| t.top_left).map(point_in_mm),
                }
            } else if let Some(dimension) =
                decode_as::<board::Dimension>(item, "kiapi.board.types.Dimension")
            {
                IpcGraphic {
                    uuid: kiid_value(dimension.id),
                    kind: "dimension".to_string(),
                    layer: layer_enum_to_name(dimension.layer).to_string(),
                    origin: dimension.text.and_then(|t| t.position).map(point_in_mm),
                }
            } else {
                continue;
            };
            graphics.push(graphic);
        }
        Ok(graphics)
    }

    /// Read the title block of a specific open document.
    pub fn get_title_block_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<TitleBlock> {
        let cmd = kiapi::common::commands::GetTitleBlockInfo {
            document: Some(document),
        };
        let response = self.send_command(&cmd, "kiapi.common.commands.GetTitleBlockInfo")?;
        let info: kiapi::common::types::TitleBlockInfo =
            unpack_required(response, "GetTitleBlockInfo")?;
        Ok(TitleBlock {
            title: info.title,
            date: info.date,
            revision: info.revision,
            company: info.company,
            comments: [
                info.comment1,
                info.comment2,
                info.comment3,
                info.comment4,
                info.comment5,
                info.comment6,
                info.comment7,
                info.comment8,
                info.comment9,
            ],
        })
    }

    /// Replace every field of a specific open document's title block.
    ///
    /// The PCB editor handles `SetTitleBlockInfo` from KiCad 10.0.1 on and
    /// answers `AS_UNHANDLED` before that. It marks the board modified, does
    /// not save it, and records no undo step.
    pub fn set_title_block_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        block: &TitleBlock,
    ) -> Result<()> {
        let [comment1, comment2, comment3, comment4, comment5, comment6, comment7, comment8, comment9] =
            block.comments.clone();
        let cmd = kiapi::common::commands::SetTitleBlockInfo {
            document: Some(document),
            title_block: Some(kiapi::common::types::TitleBlockInfo {
                title: block.title.clone(),
                date: block.date.clone(),
                revision: block.revision.clone(),
                company: block.company.clone(),
                comment1,
                comment2,
                comment3,
                comment4,
                comment5,
                comment6,
                comment7,
                comment8,
                comment9,
            }),
        };
        self.send_command(&cmd, "kiapi.common.commands.SetTitleBlockInfo")?;
        Ok(())
    }

    /// Add a track segment to the board.
    #[allow(clippy::too_many_arguments)]
    pub fn add_track(
        &self,
        net_name: &str,
        layer: &str,
        width: f64,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    ) -> Result<()> {
        self.add_tracks_in(
            self.get_board_document()?,
            net_name,
            layer,
            width,
            &[(x1, y1, x2, y2)],
        )
    }

    /// Add track segments `(x1, y1, x2, y2)` of one net to a specific open
    /// document, in a single `CreateItems`.
    pub fn add_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
        layer: &str,
        width: f64,
        segments: &[(f64, f64, f64, f64)],
    ) -> Result<()> {
        let net_code = self.resolve_net_code_in(document.clone(), net_name)?;
        let items = segments
            .iter()
            .map(|&(x1, y1, x2, y2)| {
                let track =
                    crate::builders::build_track(net_name, net_code, layer, width, x1, y1, x2, y2);
                crate::builders::pack_any(&track, "kiapi.board.types.Track")
            })
            .collect();
        self.create_items_in(document, items)
    }

    /// Add a through via (F.Cu → B.Cu) to the board.
    ///
    /// Uses the protobuf `Via` message via `create_items`, the same path as
    /// [`add_track`](Self::add_track). The previous implementation sent a bare
    /// `(via …)` S-expression through `ParseAndCreateItemsFromString`, which
    /// returned success but never created the via (see `builders::build_via`).
    pub fn add_via(&self, net_name: &str, x: f64, y: f64, drill: f64, pad_size: f64) -> Result<()> {
        let net_code = self.resolve_net_code(net_name)?;
        let via = crate::builders::build_via(net_name, net_code, x, y, drill, pad_size);
        let any = crate::builders::pack_any(&via, "kiapi.board.types.Via");
        self.create_items(vec![any])?;
        Ok(())
    }

    /// Add a copper zone to the live board and refill it, returning the KIID
    /// KiCad assigned if it reported one.
    ///
    /// The refill is part of the operation rather than the caller's problem: a
    /// zone created over IPC arrives unfilled, so without it the user sees an
    /// outline and no copper and reasonably concludes the tool did nothing.
    ///
    /// An error KiCad answered with a status means no zone was created. An
    /// error carrying [`IpcOutcomeUnknown`] means the reply to `CreateItems`
    /// was lost: the zone may exist, so inspect the board before adding it
    /// again. Once the zone exists, the refill's outcome is reported beside
    /// its id: a refill KiCad refuses leaves the zone in place, and adding it
    /// again would duplicate it.
    pub fn add_zone(&self, spec: &crate::builders::ZoneSpec<'_>) -> Result<AddedZone> {
        let net_code = self.resolve_net_code(spec.net_name)?;
        let zone = crate::builders::build_zone(spec, net_code);
        let any = crate::builders::pack_any(&zone, "kiapi.board.types.Zone");
        let created = self.create_items_returning(vec![any])?;
        // The zone exists from here on: a refill that fails is reported
        // beside it, not in place of it.
        let refill = self.refill_zones();
        // Discriminate on the declared type, never on whether a decode happens
        // to succeed — see `builders::any_is` for why that distinction cost
        // every synced footprint its graphics (#244).
        let id = created
            .iter()
            .find(|item| crate::builders::any_is(item, "kiapi.board.types.Zone"))
            .and_then(|item| kiapi::board::types::Zone::decode(item.value.as_slice()).ok())
            .and_then(|zone| zone.id)
            .map(|id| id.value)
            .filter(|id| !id.is_empty());
        Ok(AddedZone { id, refill })
    }

    /// One BGA-fanout element: a via and the stub track reaching it.
    pub fn apply_fanout(
        &self,
        net_stubs: &[(String, f64, f64, f64, f64)],
        vias: &[(String, f64, f64)],
        layer: &str,
        track_width: f64,
        via_drill: f64,
        via_pad: f64,
    ) -> Result<usize> {
        // Every element in ONE create_items inside one commit: a fanout is a
        // single design decision and must be a single undo step.
        self.run_commit("BGA fanout", |client| {
            let mut items = Vec::with_capacity(net_stubs.len() + vias.len());
            for (net, x1, y1, x2, y2) in net_stubs {
                // Netless copper (a fanout of unconnected BGA pads) uses net
                // code 0 rather than failing name resolution on "".
                let code = if net.is_empty() {
                    0
                } else {
                    client.resolve_net_code(net)?
                };
                let track =
                    crate::builders::build_track(net, code, layer, track_width, *x1, *y1, *x2, *y2);
                items.push(crate::builders::pack_any(&track, "kiapi.board.types.Track"));
            }
            for (net, x, y) in vias {
                let code = if net.is_empty() {
                    0
                } else {
                    client.resolve_net_code(net)?
                };
                let via = crate::builders::build_via(net, code, *x, *y, via_drill, via_pad);
                items.push(crate::builders::pack_any(&via, "kiapi.board.types.Via"));
            }
            let count = items.len();
            client.create_items(items)?;
            Ok(count)
        })
    }

    /// Delete one observed trace segment from the requested board.
    ///
    /// `DeleteItems` accepts any board-item KIID, so the item must first be
    /// proven to belong to the requested board's trace set. KiCad before 10.0.7
    /// omits per-item deletion results (10.0.7 added them, KiCad 77e2d53da2); a
    /// second trace query therefore proves the observed segment is gone before
    /// this reports success.
    pub fn delete_trace_segment_verified(
        &self,
        requested: &Path,
        uuid: &str,
    ) -> Result<Option<IpcTrack>> {
        let document = self.find_open_board(requested)?;
        let before = self
            .read_tracks_in(document.clone(), None, None, true)
            .map_err(delete_inventory_refusal)?;
        let Some(track) = before.into_iter().find(|track| track.uuid == uuid) else {
            return Ok(None);
        };

        self.delete_items_in(document.clone(), vec![uuid.to_string()])?;
        let readback = (|| {
            let tracks = self.read_tracks_in(document.clone(), None, None, true)?;
            anyhow::ensure!(
                !tracks.iter().any(|track| track.uuid == uuid),
                "trace is still present"
            );
            Ok(())
        })();
        verify_after_write(
            "DeleteItems",
            &document,
            &format!("trace '{uuid}'"),
            readback,
        )?;
        Ok(Some(track))
    }

    /// Change one observed trace segment in place, keeping its KIID.
    ///
    /// The layer and net are checked against the board before anything is
    /// sent, and the update is one `UpdateItems` in one commit, so a refusal
    /// leaves the track as it was and a success is one undo step (#366).
    /// Fields `edit` does not name, such as the lock, are carried over from
    /// KiCad's own message.
    pub fn modify_trace_segment_verified(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
        edit: &IpcTrackEdit<'_>,
    ) -> Result<IpcTraceModify> {
        let Some(mut track) = self.find_track_in(document.clone(), uuid)? else {
            return Ok(IpcTraceModify::NotFound);
        };
        let layer = crate::builders::try_layer_from_name(edit.layer)? as i32;
        let enabled = self.get_layers_in(document.clone())?;
        if !enabled.iter().any(|enabled| enabled.id == layer) {
            return Ok(IpcTraceModify::LayerNotOnBoard {
                copper: enabled
                    .into_iter()
                    .filter(|l| copperpour_sexp::layers::is_copper_name(&l.name))
                    .map(|l| l.name)
                    .collect(),
            });
        }
        let Some(net) = self
            .get_nets_in(document.clone())?
            .into_iter()
            .find(|net| net.name == edit.net_name)
        else {
            return Ok(IpcTraceModify::UnknownNet);
        };

        track.start = Some(crate::builders::vec2(edit.start.x, edit.start.y));
        track.end = Some(crate::builders::vec2(edit.end.x, edit.end.y));
        track.width = Some(crate::builders::distance(edit.width));
        track.layer = layer;
        track.net = Some(crate::builders::net(&net.name, net.netcode));
        let packed = crate::builders::pack_any(&track, "kiapi.board.types.Track");
        self.run_commit("Modify trace", |client| {
            client.update_items_in(document.clone(), vec![packed])
        })?;

        let unproven = match self.find_track_in(document, uuid) {
            Ok(Some(after)) if holds_edit(&after, &track) => return Ok(IpcTraceModify::Modified),
            Ok(Some(after)) => format!("reads back as {after:?}, not as sent"),
            Ok(None) => "is no longer on the board".to_string(),
            Err(error) => format!("could not be read back: {error:#}"),
        };
        Ok(IpcTraceModify::Unproven(format!(
            "trace segment '{uuid}' {unproven}"
        )))
    }

    /// The straight track carrying `uuid` on one exact open board, as KiCad's
    /// message. `GetItemsById` takes any item's KIID, so the type is checked.
    fn find_track_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
    ) -> Result<Option<kiapi::board::types::Track>> {
        for item in self.get_items_by_id_in(document, &[uuid.to_string()])? {
            if !crate::builders::any_is(&item, "kiapi.board.types.Track") {
                continue;
            }
            let track = kiapi::board::types::Track::decode(item.value.as_slice())
                .context("KiCad returned an unreadable track")?;
            if track.id.as_ref().map(|id| id.value.as_str()) == Some(uuid) {
                return Ok(Some(track));
            }
        }
        Ok(None)
    }

    /// Query tracks, optionally filtered by net and/or layer.
    pub fn get_tracks(
        &self,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
    ) -> Result<Vec<IpcTrack>> {
        self.get_tracks_in(self.get_board_document()?, net_filter, layer_filter)
    }

    /// As [`Self::get_tracks`], targeting one exact open document.
    pub fn get_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
    ) -> Result<Vec<IpcTrack>> {
        self.read_tracks_in(document, net_filter, layer_filter, false)
    }

    fn read_tracks_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_filter: Option<&str>,
        layer_filter: Option<&str>,
        strict: bool,
    ) -> Result<Vec<IpcTrack>> {
        let kind = kiapi::common::types::KiCadObjectType::KotPcbTrace;
        let items = if strict {
            self.read_item_inventory::<kiapi::board::types::Track>(
                &document,
                kind,
                "kiapi.board.types.Track",
                |track| track.id.as_ref(),
            )?
            .into_values()
            .collect()
        } else {
            self.get_items_in(document, kind)?
                .into_iter()
                .filter(|item| crate::builders::any_is(item, "kiapi.board.types.Track"))
                .filter_map(|item| unpack_any::<kiapi::board::types::Track>(&item).ok())
                .collect::<Vec<_>>()
        };
        let mut tracks = Vec::new();
        for track in &items {
            let net_name = track.net.as_ref().map(|n| n.name.as_str()).unwrap_or("");
            let layer_name = layer_enum_to_name(track.layer);

            // Apply net filter
            if let Some(nf) = net_filter {
                if net_name != nf {
                    continue;
                }
            }
            // Apply layer filter
            if let Some(lf) = layer_filter {
                if layer_name != lf {
                    continue;
                }
            }

            let start = track.start.as_ref();
            let end = track.end.as_ref();
            let uuid = track
                .id
                .as_ref()
                .map(|id| id.value.clone())
                .unwrap_or_default();
            tracks.push(IpcTrack {
                uuid,
                net_name: net_name.to_string(),
                layer: layer_name.to_string(),
                width: track
                    .width
                    .as_ref()
                    .map(|w| crate::builders::nm_to_mm(w.value_nm))
                    .unwrap_or(0.25),
                start: IpcVector2 {
                    x: start
                        .map(|p| crate::builders::nm_to_mm(p.x_nm))
                        .unwrap_or(0.0),
                    y: start
                        .map(|p| crate::builders::nm_to_mm(p.y_nm))
                        .unwrap_or(0.0),
                },
                end: IpcVector2 {
                    x: end
                        .map(|p| crate::builders::nm_to_mm(p.x_nm))
                        .unwrap_or(0.0),
                    y: end
                        .map(|p| crate::builders::nm_to_mm(p.y_nm))
                        .unwrap_or(0.0),
                },
            });
        }
        Ok(tracks)
    }

    /// Move a footprint to a new position.
    pub fn move_footprint(&self, reference: &str, x: f64, y: f64) -> Result<()> {
        self.send_footprint_move_in(self.get_board_document()?, reference, x, y)
            .map(|_| ())
    }

    /// Move one footprint and verify that KiCad holds the original KIID at the new anchor.
    pub fn move_footprint_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        x: f64,
        y: f64,
    ) -> Result<IpcVector2> {
        let sent = self.send_footprint_move_in(document.clone(), reference, x, y)?;
        let target = format!(
            "footprint '{reference}', KIID {:?}",
            sent.id.as_ref().map(|id| &id.value)
        );
        let readback = (|| {
            let id = sent
                .id
                .as_ref()
                .map(|id| id.value.as_str())
                .filter(|id| !id.is_empty())
                .context("the moved footprint has no readable KIID")?;
            let held = self
                .read_item_inventory::<kiapi::board::types::FootprintInstance>(
                    &document,
                    kiapi::common::types::KiCadObjectType::KotPcbFootprint,
                    "kiapi.board.types.FootprintInstance",
                    |fp| fp.id.as_ref(),
                )?
                .remove(id)
                .context("readback does not list the moved footprint")?;
            anyhow::ensure!(
                crate::builders::footprint_reference(&held) == reference
                    && held.layer == sent.layer
                    && held.orientation == sent.orientation,
                "readback has an unexpected footprint reference, layer, or rotation"
            );
            let position = held
                .position
                .context("readback has no footprint position")?;
            anyhow::ensure!(
                Some(position) == sent.position,
                "readback has an unexpected footprint position"
            );
            Ok(point_in_mm(position))
        })();
        verify_after_write("UpdateItems", &document, &target, readback)
    }

    fn send_footprint_move_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        x: f64,
        y: f64,
    ) -> Result<kiapi::board::types::FootprintInstance> {
        // Find the footprint, update position, send UpdateItems
        let items = self.get_items_in(
            document.clone(),
            kiapi::common::types::KiCadObjectType::KotPcbFootprint,
        )?;
        for item in &items {
            if let Ok(mut fp) =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            {
                let ref_text = fp
                    .reference_field
                    .as_ref()
                    .and_then(|f| f.text.as_ref())
                    .and_then(|bt| bt.text.as_ref())
                    .map(|t| t.text.as_str())
                    .unwrap_or("");
                if ref_text == reference {
                    let old = fp.position.unwrap_or_default();
                    let new_pos = crate::builders::vec2(x, y);
                    fp.position = Some(new_pos);
                    // KiCAD carries the footprint's children (pads, silk,
                    // text) in absolute board coordinates and re-creates them
                    // verbatim on update, so they must be shifted along with
                    // the anchor (issue #23).
                    crate::transform::transform_footprint_children(
                        &mut fp,
                        &crate::transform::Xform::Translate {
                            dx_nm: new_pos.x_nm - old.x_nm,
                            dy_nm: new_pos.y_nm - old.y_nm,
                        },
                    )?;
                    let any = crate::builders::pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    self.update_items_in(document.clone(), vec![any])?;
                    return Ok(fp);
                }
            }
        }
        Err(missing_footprint(reference).into())
    }

    /// List the graphic items inside a placed footprint.
    ///
    /// Points come back in footprint-local millimetres — the coordinates the
    /// `.kicad_mod` shows — not the absolute board coordinates KiCad carries
    /// them in over IPC. See `set_footprint_graphic_points` for why.
    pub fn list_footprint_graphics(&self, reference: &str) -> Result<Vec<IpcFootprintGraphic>> {
        let (fp, _) = self.find_footprint_instance(reference)?;
        let (anchor, angle) = footprint_frame(&fp);
        let to_local = crate::transform::Xform::Rotate {
            cx_nm: anchor.0,
            cy_nm: anchor.1,
            delta_deg: -angle,
        };

        let mut out = Vec::new();
        for any in &fp
            .definition
            .as_ref()
            .map(|d| d.items.clone())
            .unwrap_or_default()
        {
            if !crate::builders::any_is(any, "kiapi.board.types.BoardGraphicShape") {
                continue;
            }
            let Ok(shape) = kiapi::board::types::BoardGraphicShape::decode(any.value.as_slice())
            else {
                continue;
            };
            let Some(geometry) = shape.shape.as_ref().and_then(|s| s.geometry.as_ref()) else {
                continue;
            };
            let uuid = shape
                .id
                .as_ref()
                .map(|k| k.value.clone())
                .unwrap_or_default();
            let kind = geometry_kind(geometry).to_string();
            let (outlines, holes) = polygon_extent(geometry);
            out.push(IpcFootprintGraphic {
                editable: kind == "polygon" && outlines == 1 && holes == 0 && !uuid.is_empty(),
                uuid,
                kind,
                outlines,
                holes,
                layer: layer_enum_to_name(shape.layer).to_string(),
                points: geometry_points(geometry)
                    .into_iter()
                    .map(|(x, y)| {
                        let (lx, ly) = to_local.point(x, y);
                        IpcVector2 {
                            x: nm_to_mm(lx - anchor.0),
                            y: nm_to_mm(ly - anchor.1),
                        }
                    })
                    .collect(),
            });
        }
        Ok(out)
    }

    /// Replace the vertices of one graphic item inside a placed footprint.
    ///
    /// `points_mm` are footprint-local, matching what the `.kicad_mod` shows.
    /// KiCad carries a footprint's children in absolute board coordinates over
    /// IPC and re-creates them verbatim on update (the same reason
    /// `move_footprint` has to shift them), so they are rotated by the
    /// instance's orientation and translated onto its position here rather
    /// than making every caller redo that arithmetic against the wrong frame.
    pub fn set_footprint_graphic_points(
        &self,
        reference: &str,
        uuid: &str,
        points_mm: &[(f64, f64)],
    ) -> Result<String> {
        let (mut fp, _) = self.find_footprint_instance(reference)?;
        let (anchor, angle) = footprint_frame(&fp);
        let to_board = crate::transform::Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: angle,
        };

        let definition = fp.definition.as_mut().ok_or_else(|| {
            PreflightRefusal::check_failed(format!("footprint '{reference}' carries no definition"))
        })?;

        for any in definition.items.iter_mut() {
            // Discriminate before decoding. A pad decodes happily as a
            // `BoardGraphicShape`, so this loop was selecting candidates the
            // same way `apply_footprint_fields` did when it destroyed every
            // footprint's artwork (#244).
            //
            // Measured, so as not to overstate it: today the pad cannot
            // actually reach the write. `Pad.id` is tag 1 and
            // `BoardGraphicShape.id` is tag 4, so a pad's KIID does *not* land
            // in `shape.id`, the uuid never matches, and the geometry guard
            // would refuse it anyway. Both of those are accidents of the
            // current schema. The check makes the safety a property of this
            // code instead of of KiCad's field numbering.
            if !crate::builders::any_is(any, "kiapi.board.types.BoardGraphicShape") {
                continue;
            }
            let Ok(mut shape) =
                kiapi::board::types::BoardGraphicShape::decode(any.value.as_slice())
            else {
                continue;
            };
            if shape.id.as_ref().map(|k| k.value.as_str()) != Some(uuid) {
                continue;
            }

            let kind =
                replace_polygon_outline(&mut shape, reference, uuid, points_mm, anchor, &to_board)
                    .map_err(|error| PreflightRefusal::check_failed(error.to_string()))?;

            *any = pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
            let packed = pack_any(&fp, "kiapi.board.types.FootprintInstance");
            self.update_items(vec![packed])?;
            return Ok(kind.to_string());
        }

        Err(PreflightRefusal::check_failed(format!(
            "graphic '{}' not found on footprint '{}' — call list_board_footprint_graphics \
             for the UUIDs it does have",
            uuid, reference
        ))
        .into())
    }

    /// The footprints on the active board that decode, in KiCad's order.
    fn active_footprints(&self) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        Ok(self
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?
            .iter()
            .filter_map(|item| {
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
            })
            .collect())
    }

    /// The placed footprint carrying `reference`, and its index among items.
    fn find_footprint_instance(
        &self,
        reference: &str,
    ) -> Result<(kiapi::board::types::FootprintInstance, usize)> {
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        for (i, item) in items.iter().enumerate() {
            if let Ok(fp) = kiapi::board::types::FootprintInstance::decode(item.value.as_slice()) {
                let ref_text = fp
                    .reference_field
                    .as_ref()
                    .and_then(|f| f.text.as_ref())
                    .and_then(|bt| bt.text.as_ref())
                    .map(|t| t.text.as_str())
                    .unwrap_or("");
                if ref_text == reference {
                    return Ok((fp, i));
                }
            }
        }
        Err(missing_footprint(reference).into())
    }

    /// The 3D models a placed footprint carries, read straight off its
    /// `definition.items`. Used only for readback evidence — `flip_footprint`
    /// never computes or writes a model transform itself; that is native
    /// KiCad's job via `FlipItems`.
    fn footprint_3d_models(
        fp: &kiapi::board::types::FootprintInstance,
    ) -> Result<Vec<crate::types::IpcFootprint3DModel>> {
        let definition = fp
            .definition
            .as_ref()
            .context("footprint readback has no definition, so its 3D models are unknown")?;
        definition
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| crate::builders::any_is(item, "kiapi.board.types.Footprint3DModel"))
            .map(|(index, item)| {
                let model = kiapi::board::types::Footprint3DModel::decode(item.value.as_slice())
                    .with_context(|| {
                        format!("3D model {index} is not valid Footprint3DModel evidence")
                    })?;
                let vector = |value: Option<kiapi::common::types::Vector3D>, field: &str| {
                    value
                        .map(|value| crate::types::IpcVector3 {
                            x: value.x_nm,
                            y: value.y_nm,
                            z: value.z_nm,
                        })
                        .with_context(|| format!("3D model {index} has no {field} readback"))
                };
                Ok(crate::types::IpcFootprint3DModel {
                    filename: model.filename,
                    offset_mm: vector(model.offset, "offset_mm")?,
                    rotation_degrees: vector(model.rotation, "rotation_degrees")?,
                    scale: vector(model.scale, "scale")?,
                    visible: model.visible,
                    opacity: model.opacity,
                })
            })
            .collect()
    }

    fn footprint_3d_model_message(
        model: &crate::types::IpcFootprint3DModel,
    ) -> kiapi::board::types::Footprint3DModel {
        let vector = |value: crate::types::IpcVector3| kiapi::common::types::Vector3D {
            x_nm: value.x,
            y_nm: value.y,
            z_nm: value.z,
        };
        kiapi::board::types::Footprint3DModel {
            filename: model.filename.clone(),
            scale: Some(vector(model.scale)),
            rotation: Some(vector(model.rotation_degrees)),
            offset: Some(vector(model.offset_mm)),
            visible: model.visible,
            opacity: model.opacity,
        }
    }

    pub(super) fn footprint_inventory_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        let footprints = self.read_footprint_inventory_in(document)?;
        if footprints
            .iter()
            .any(|fp| crate::builders::footprint_reference(fp).is_empty())
        {
            return Err(PreflightRefusal::check_failed(
                "Cannot read footprint inventory: footprint has no readable reference",
            )
            .into());
        }
        Ok(footprints)
    }

    fn read_footprint_inventory_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<kiapi::board::types::FootprintInstance>> {
        let reply = self.get_items_response_in(
            document,
            &[kiapi::common::types::KiCadObjectType::KotPcbFootprint],
        )?;
        let inventory: kiapi::common::commands::GetItemsResponse = unpack_typed(
            reply,
            "GetItems",
            "kiapi.common.commands.GetItemsResponse",
        )
        .map_err(|error| {
            PreflightRefusal::check_failed(format!("Cannot read footprint inventory: {error:#}"))
        })?;
        ensure_item_request_ok(inventory.status, "item retrieval")?;
        let mut footprints = Vec::with_capacity(inventory.items.len());
        for item in inventory.items {
            let footprint = (|| -> Result<_> {
                anyhow::ensure!(
                    crate::builders::any_is(&item, "kiapi.board.types.FootprintInstance"),
                    "unexpected inventory item type {}",
                    item.type_url
                );
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                    .map_err(Into::into)
            })()
            .map_err(|error| {
                PreflightRefusal::check_failed(format!(
                    "Cannot read footprint inventory: {error:#}"
                ))
            })?;
            footprints.push(footprint);
        }
        Ok(footprints)
    }

    fn find_footprint_instance_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<kiapi::board::types::FootprintInstance> {
        let mut matches: Vec<_> = self
            .footprint_inventory_in(document)?
            .into_iter()
            .filter(|footprint| crate::builders::footprint_reference(footprint) == reference)
            .collect();
        match matches.len() {
            0 => Err(FootprintTargetError::Missing {
                reference: reference.to_string(),
            }
            .into()),
            1 => Ok(matches.remove(0)),
            matches => Err(FootprintTargetError::Ambiguous {
                reference: reference.to_string(),
                matches,
            }
            .into()),
        }
    }

    /// Read one exact placed footprint's ordered 3D-model list from live KiCad.
    pub fn footprint_3d_model_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<crate::types::IpcFootprint3DModelSnapshot> {
        let footprint = self.find_footprint_instance_in(document, reference)?;
        let kiid = footprint
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("footprint '{reference}' has no KIID"))?;
        Ok(crate::types::IpcFootprint3DModelSnapshot {
            reference: reference.to_string(),
            kiid,
            models: Self::footprint_3d_models(&footprint)?,
        })
    }

    /// Edit one exact ordered 3D-model entry by updating the complete parent
    /// footprint in one KiCad undo transaction, then prove the result through
    /// a fresh readback. This method never saves the board.
    pub fn edit_footprint_3d_models_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        expected_before: crate::types::IpcFootprint3DModelSnapshot,
        edit: crate::types::IpcFootprint3DModelEdit,
    ) -> Result<crate::types::IpcFootprint3DModelEditOutcome> {
        use crate::types::IpcFootprint3DModelEdit::{Append, Remove, Replace};
        use crate::types::IpcFootprint3DModelEditOutcome::{Applied, Conflict, Uncertain};

        let mut footprint = self.find_footprint_instance_in(document.clone(), reference)?;
        let before = crate::types::IpcFootprint3DModelSnapshot {
            reference: reference.to_string(),
            kiid: footprint
                .id
                .as_ref()
                .map(|id| id.value.clone())
                .filter(|value| !value.is_empty())
                .with_context(|| format!("footprint '{reference}' has no KIID"))?,
            models: Self::footprint_3d_models(&footprint)?,
        };
        if before != expected_before {
            return Ok(Conflict {
                expected: expected_before,
                observed: before,
            });
        }
        let definition = footprint
            .definition
            .as_mut()
            .with_context(|| format!("footprint '{reference}' carries no definition"))?;
        let model_positions = definition
            .items
            .iter()
            .enumerate()
            .filter_map(|(position, item)| {
                crate::builders::any_is(item, "kiapi.board.types.Footprint3DModel")
                    .then_some(position)
            })
            .collect::<Vec<_>>();

        match &edit {
            Append { model } => {
                let insert_at = model_positions
                    .last()
                    .map(|position| position + 1)
                    .unwrap_or(definition.items.len());
                definition.items.insert(
                    insert_at,
                    crate::builders::pack_any(
                        &Self::footprint_3d_model_message(model),
                        "kiapi.board.types.Footprint3DModel",
                    ),
                );
            }
            Replace { index, model } => {
                let position = *model_positions.get(*index).with_context(|| {
                    format!(
                        "3D-model index {index} is out of range for {} entries",
                        model_positions.len()
                    )
                })?;
                definition.items[position] = crate::builders::pack_any(
                    &Self::footprint_3d_model_message(model),
                    "kiapi.board.types.Footprint3DModel",
                );
            }
            Remove { index } => {
                let position = *model_positions.get(*index).with_context(|| {
                    format!(
                        "3D-model index {index} is out of range for {} entries",
                        model_positions.len()
                    )
                })?;
                definition.items.remove(position);
            }
        }

        let expected_models = Self::footprint_3d_models(&footprint)?;
        if expected_models == before.models {
            return Ok(Applied {
                before: before.clone(),
                after: before,
                changed: false,
            });
        }

        let packed = crate::builders::pack_any(&footprint, "kiapi.board.types.FootprintInstance");
        let mutation = self.run_commit("Edit placed footprint 3D models", |client| {
            client.update_items_in(document.clone(), vec![packed])
        });
        let readback = self.footprint_3d_model_snapshot_in(document, reference);

        match (mutation, readback) {
            (Ok(()), Ok(after)) if after.kiid == before.kiid && after.models == expected_models => {
                Ok(Applied {
                    before,
                    after,
                    changed: true,
                })
            }
            (Err(_), Ok(after))
                if after.kiid == before.kiid && after.models == expected_models =>
            {
                Ok(Applied {
                    before,
                    after,
                    changed: true,
                })
            }
            (Err(error), Ok(after)) if after.kiid == before.kiid && after.models == before.models => {
                Err(error).context("KiCad rejected the 3D-model edit; fresh readback confirmed the footprint is unchanged")
            }
            (mutation, readback) => Ok(Uncertain {
                reference: reference.to_string(),
                kiid: before.kiid,
                expected_models,
                observed_models: readback.ok().map(|snapshot| snapshot.models),
                reason: match mutation {
                    Ok(()) => "KiCad accepted the parent-footprint update, but fresh readback did not confirm the requested 3D-model list".to_string(),
                    Err(error) => format!(
                        "the parent-footprint update returned an error and fresh readback did not prove either the old or requested 3D-model list: {error:#}"
                    ),
                },
            }),
        }
    }

    /// Flip a placed footprint to `target_layer` ("F.Cu" or "B.Cu") using
    /// KiCad 10.0.6's native `FlipItems` command, when the board is open live
    /// in KiCad.
    ///
    /// Implements the contract accepted for issue #604:
    ///
    /// * The footprint is resolved by reference, or by the caller's exact
    ///   `kiid`, to its live KIID first — reference is discovery input, KIID
    ///   is mutation identity, exactly like [`Self::move_footprint`]. A
    ///   reference several footprints carry, given without `kiid`, is refused
    ///   with their KIIDs, as `edit_footprint_in` refuses it.
    /// * Already on the requested layer → a readback-derived no-op; no
    ///   `FlipItems` call is made.
    /// * Otherwise `FlipItems` is sent with `BFD_TOP_BOTTOM` (the same
    ///   Y-coordinate reflection the closed-board file fallback performs)
    ///   inside one KiCad commit/undo transaction. This method never saves.
    /// * The protocol explicitly allows an envelope `IRS_OK` even when zero
    ///   items were flipped, so that status is never treated as proof.
    ///   Success requires exactly one `flipped_items` entry whose status is
    ///   `ISC_OK` and whose returned item is a `FootprintInstance` carrying
    ///   the requested KIID.
    /// * After the mutation, a *fresh* read (never the mutation response)
    ///   independently confirms the target layer, identity, and the
    ///   footprint's 3D-model state.
    /// * `AS_UNHANDLED`/`AS_UNIMPLEMENTED` is authoritative evidence that
    ///   this KiCad build predates native `FlipItems`, never inferred from a
    ///   version string.
    pub fn flip_footprint(
        &self,
        reference: &str,
        kiid: Option<&str>,
        target_layer: &str,
    ) -> Result<crate::types::IpcFlipOutcome> {
        use crate::types::IpcFlipOutcome;
        use footprint_edit::SelectedTarget;

        let target_board_layer = crate::builders::layer_from_name(target_layer);
        let inventory = self.active_footprints()?;
        let fp = match footprint_edit::select_footprint_target(&inventory, reference, kiid)? {
            SelectedTarget::Found(fp) => fp,
            SelectedTarget::StaleTarget { target, reason } => {
                return Ok(IpcFlipOutcome::StaleTarget { target, reason });
            }
            SelectedTarget::Ambiguous {
                target,
                candidates,
                reason,
            } => {
                return Ok(IpcFlipOutcome::AmbiguousTarget {
                    target,
                    candidates,
                    reason,
                });
            }
        };
        let kiid = fp
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("footprint '{reference}' has no KIID to flip"))?;
        let previous_layer = layer_enum_to_name(fp.layer).to_string();

        if fp.layer == target_board_layer as i32 {
            return Ok(IpcFlipOutcome::Flipped {
                reference: reference.to_string(),
                kiid,
                previous_layer: previous_layer.clone(),
                layer: previous_layer,
                already_on_layer: true,
                models: Self::footprint_3d_models(fp)?,
            });
        }

        let flip_kiid = kiid.clone();
        let commit_result = self.run_commit("Flip footprint", move |client| {
            let doc = client.get_board_document()?;
            let header = header_for(doc);
            let cmd = kiapi::board::commands::FlipItems {
                header: Some(header),
                items: vec![kiapi::common::types::Kiid {
                    value: flip_kiid.clone(),
                }],
                direction: kiapi::board::commands::BoardFlipDirection::BfdTopBottom as i32,
            };
            let response_any = client.send_command(&cmd, "kiapi.board.commands.FlipItems")?;
            let response: kiapi::board::commands::FlipItemsResponse =
                unpack_required(response_any, "FlipItems")?;

            // The 10.0.6 protocol explicitly permits IRS_OK with zero flipped
            // items (board_commands.proto, FlipItemsResponse.status doc
            // comment) — envelope success is never, by itself, proof.
            if response.flipped_items.len() != 1 {
                anyhow::bail!(
                    "KiCad returned {} flip results for 1 requested item",
                    response.flipped_items.len()
                );
            }
            let result = &response.flipped_items[0];
            let status = result
                .status
                .as_ref()
                .context("KiCad returned a flip result without an item status")?;
            if status.code() != kiapi::common::commands::ItemStatusCode::IscOk {
                anyhow::bail!(
                    "KiCad footprint flip failed: {} ({})",
                    status.error_message,
                    status.code().as_str_name()
                );
            }
            let item_any = result
                .item
                .as_ref()
                .context("KiCad returned an ISC_OK flip result without an item")?;
            if !crate::builders::any_is(item_any, "kiapi.board.types.FootprintInstance") {
                anyhow::bail!(
                    "KiCad returned a flip result of unexpected type '{}'",
                    crate::builders::any_type_name(item_any)
                );
            }
            let flipped =
                kiapi::board::types::FootprintInstance::decode(item_any.value.as_slice())
                    .context("KiCad returned an unreadable flipped footprint")?;
            let returned_kiid = flipped.id.as_ref().map(|k| k.value.as_str()).unwrap_or("");
            if returned_kiid != flip_kiid {
                anyhow::bail!(
                    "KiCad flipped item '{returned_kiid}' does not match requested KIID '{flip_kiid}'"
                );
            }
            Ok(())
        });

        if let Err(error) = commit_result {
            if let Some(status) = ApiStatusError::from_error(&error) {
                if status.is_unsupported() {
                    let kicad_version = self.get_kicad_version().ok();
                    return Ok(IpcFlipOutcome::Unsupported { kicad_version });
                }
            }
            return Err(error);
        }

        // Fresh readback — never the mutation response — is the only
        // evidence that counts for the final layer, identity and 3D-model
        // state (accepted #604 contract). It reads by the KIID the flip
        // keeps, since another footprint may carry the same reference.
        let readback = self.active_footprints().and_then(|footprints| {
            let mut matches: Vec<_> = footprints
                .into_iter()
                .filter(|footprint| text_edit::footprint_kiid(footprint) == kiid)
                .collect();
            anyhow::ensure!(
                matches.len() == 1,
                "KiCad lists {} footprints with KIID '{kiid}'",
                matches.len()
            );
            Ok(matches.remove(0))
        });
        let readback_fp = match readback {
            Ok(found) => found,
            Err(error) => {
                return Ok(IpcFlipOutcome::Uncertain {
                    reference: reference.to_string(),
                    kiid,
                    requested_layer: target_layer.to_string(),
                    reason: format!(
                        "post-flip readback could not resolve the footprint: {error:#}"
                    ),
                });
            }
        };
        if readback_fp.layer != target_board_layer as i32 {
            return Ok(IpcFlipOutcome::Uncertain {
                reference: reference.to_string(),
                kiid,
                requested_layer: target_layer.to_string(),
                reason: format!(
                    "post-flip readback reports layer '{}', not the requested '{target_layer}'",
                    layer_enum_to_name(readback_fp.layer)
                ),
            });
        }

        let models = match Self::footprint_3d_models(&readback_fp) {
            Ok(models) => models,
            Err(error) => {
                return Ok(IpcFlipOutcome::Uncertain {
                    reference: reference.to_string(),
                    kiid,
                    requested_layer: target_layer.to_string(),
                    reason: format!(
                        "post-flip readback could not establish 3D-model state: {error:#}"
                    ),
                });
            }
        };

        Ok(IpcFlipOutcome::Flipped {
            reference: reference.to_string(),
            kiid,
            previous_layer,
            layer: layer_enum_to_name(readback_fp.layer).to_string(),
            already_on_layer: false,
            models,
        })
    }

    /// Rotate a footprint to a new angle.
    pub fn rotate_footprint(&self, reference: &str, angle: f64) -> Result<()> {
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        for item in &items {
            if let Ok(mut fp) =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            {
                let ref_text = fp
                    .reference_field
                    .as_ref()
                    .and_then(|f| f.text.as_ref())
                    .and_then(|bt| bt.text.as_ref())
                    .map(|t| t.text.as_str())
                    .unwrap_or("");
                if ref_text == reference {
                    let old_deg = fp
                        .orientation
                        .as_ref()
                        .map(|a| a.value_degrees)
                        .unwrap_or(0.0);
                    fp.orientation = Some(kiapi::common::types::Angle {
                        value_degrees: angle,
                    });
                    // Children are carried in absolute board coordinates and
                    // angles; rotate them around the anchor like KiCAD's
                    // FOOTPRINT::SetOrientation does natively (issue #23).
                    let anchor = fp.position.unwrap_or_default();
                    crate::transform::transform_footprint_children(
                        &mut fp,
                        &crate::transform::Xform::Rotate {
                            cx_nm: anchor.x_nm,
                            cy_nm: anchor.y_nm,
                            delta_deg: angle - old_deg,
                        },
                    )?;
                    let any = crate::builders::pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    self.update_items(vec![any])?;
                    return Ok(());
                }
            }
        }
        Err(missing_footprint(reference).into())
    }

    /// Set the complete placement of several footprints in one KiCad undo
    /// transaction and one `UpdateItems` request.
    ///
    /// KiCad serializes footprint children in absolute board coordinates, so
    /// every child must receive the same rigid transform as its parent. Doing
    /// that from one board snapshot also avoids the transient state and the
    /// two IPC round trips produced by a separate move followed by a rotate.
    /// Returns the placements as the board holds them after the commit —
    /// read back from KiCad, never echoed from the request (the #294/#232
    /// standard). KiCad may normalize what it stores (angles in particular),
    /// so the response has to come from the result.
    pub fn set_footprint_placements(
        &self,
        placements: &[IpcFootprintPlacement],
    ) -> Result<Vec<IpcFootprintPlacement>> {
        if placements.is_empty() {
            return Ok(Vec::new());
        }
        self.set_footprint_placements_then(placements, |_| Ok(()))
            .map(|(applied, ())| applied)
    }

    /// As [`Self::set_footprint_placements`], running `then` in the same
    /// commit once the footprints are updated, so one undo step reverses
    /// both.
    pub fn set_footprint_placements_then<T>(
        &self,
        placements: &[IpcFootprintPlacement],
        then: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<(Vec<IpcFootprintPlacement>, T)> {
        let mut requested = std::collections::HashSet::new();
        for placement in placements {
            if !requested.insert(placement.reference.as_str()) {
                anyhow::bail!(
                    "placement request contains duplicate footprint reference '{}'",
                    placement.reference
                );
            }
        }

        let then_value = self.run_commit("Set component placements", |client| {
            let items = client.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
            let mut matched = std::collections::HashSet::new();
            let mut updates = Vec::with_capacity(placements.len());

            for item in items {
                if !crate::builders::any_is(&item, "kiapi.board.types.FootprintInstance") {
                    continue;
                }
                let mut footprint =
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice())?;
                let reference = footprint
                    .reference_field
                    .as_ref()
                    .and_then(|field| field.text.as_ref())
                    .and_then(|text| text.text.as_ref())
                    .map(|text| text.text.as_str())
                    .unwrap_or("");
                let Some(target) = placements
                    .iter()
                    .find(|placement| placement.reference == reference)
                else {
                    continue;
                };
                if !matched.insert(reference.to_string()) {
                    return Err(PreflightRefusal::new(
                        PreflightCause::DuplicateReference {
                            reference: reference.to_string(),
                        },
                        format!(
                            "footprint reference '{reference}' appears more than once on the board"
                        ),
                    )
                    .into());
                }

                // Rotation about the held anchor, then translation: the same
                // transforms the copper check (#96) moves pad outlines by.
                let new_position = crate::builders::vec2(target.x, target.y);
                for xform in
                    crate::transform::placement_xforms(&footprint, new_position, target.rotation)
                {
                    crate::transform::transform_footprint_children(&mut footprint, &xform)?;
                }
                footprint.position = Some(new_position);
                footprint.orientation = Some(kiapi::common::types::Angle {
                    value_degrees: target.rotation,
                });
                updates.push(crate::builders::pack_any(
                    &footprint,
                    "kiapi.board.types.FootprintInstance",
                ));
            }

            let missing: Vec<_> = placements
                .iter()
                .filter(|placement| !matched.contains(&placement.reference))
                .map(|placement| placement.reference.as_str())
                .collect();
            if !missing.is_empty() {
                return Err(PreflightRefusal::new(
                    PreflightCause::MissingReferences {
                        references: missing
                            .iter()
                            .map(|reference| reference.to_string())
                            .collect(),
                    },
                    format!(
                        "footprint{} {} not found on board",
                        if missing.len() == 1 { "" } else { "s" },
                        missing.join(", ")
                    ),
                )
                .into());
            }

            client.update_items(updates)?;
            then(client)
        })?;

        // Post-commit read-back: report what the board holds, in request order.
        let items = self.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)?;
        let mut held = std::collections::HashMap::new();
        for item in &items {
            if !crate::builders::any_is(item, "kiapi.board.types.FootprintInstance") {
                continue;
            }
            let footprint = kiapi::board::types::FootprintInstance::decode(item.value.as_slice())?;
            let reference = footprint
                .reference_field
                .as_ref()
                .and_then(|field| field.text.as_ref())
                .and_then(|text| text.text.as_ref())
                .map(|text| text.text.clone())
                .unwrap_or_default();
            let position = footprint.position.unwrap_or_default();
            held.insert(
                reference.clone(),
                IpcFootprintPlacement {
                    reference,
                    x: nm_to_mm(position.x_nm),
                    y: nm_to_mm(position.y_nm),
                    rotation: footprint
                        .orientation
                        .as_ref()
                        .map(|angle| angle.value_degrees)
                        .unwrap_or(0.0),
                },
            );
        }
        placements
            .iter()
            .map(|placement| {
                held.remove(&placement.reference).with_context(|| {
                    format!(
                        "footprint '{}' was updated but is missing from the post-commit read-back",
                        placement.reference
                    )
                })
            })
            .collect::<Result<_>>()
            .map(|applied| (applied, then_value))
    }

    /// Delete a footprint by reference.
    pub fn delete_footprint(&self, reference: &str) -> Result<()> {
        self.delete_footprint_in(self.get_board_document()?, reference)
    }

    /// Delete a footprint on the bound board and verify absence by its original KIID.
    pub fn delete_footprint_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<()> {
        if reference.is_empty() {
            return Err(PreflightRefusal::missing_footprint(reference).into());
        }
        let inventory = || {
            self.read_item_inventory::<kiapi::board::types::FootprintInstance>(
                &document,
                kiapi::common::types::KiCadObjectType::KotPcbFootprint,
                "kiapi.board.types.FootprintInstance",
                |fp| fp.id.as_ref(),
            )
        };
        let before = inventory().map_err(delete_inventory_refusal)?;
        if before
            .values()
            .any(|fp| crate::builders::footprint_reference(fp).is_empty())
        {
            return Err(PreflightRefusal::new(
                PreflightCause::CheckIncomplete,
                "Footprint inventory has an unreadable reference; no delete was sent",
            )
            .into());
        }
        let mut matches = before
            .iter()
            .filter(|(_, fp)| crate::builders::footprint_reference(fp) == reference);
        let (id, _) = matches
            .next()
            .ok_or_else(|| PreflightRefusal::missing_footprint(reference))?;
        if matches.next().is_some() {
            return Err(PreflightRefusal::new(
                PreflightCause::DuplicateReference {
                    reference: reference.to_owned(),
                },
                format!("footprint reference '{reference}' is ambiguous"),
            )
            .into());
        }
        self.delete_items_in(document.clone(), vec![id.clone()])?;
        let readback = inventory().and_then(|after| {
            anyhow::ensure!(!after.contains_key(id), "footprint is still present");
            Ok(())
        });
        verify_after_write(
            "DeleteItems",
            &document,
            &format!("footprint '{reference}', KIID '{id}'"),
            readback,
        )
    }

    /// Build a typed footprint item suitable for [`Self::create_items`].
    ///
    /// Children (pads and graphics) are emitted in ABSOLUTE board
    /// coordinates: KiCAD serializes `FootprintInstance` children that way
    /// and re-creates them verbatim (issue #23 — see the `transform` module
    /// docs), so every footprint-local point is rotated and translated here.
    ///
    /// An associated function rather than a method: it is pure construction,
    /// and callers that never dial KiCAD (library-side planning) must not
    /// need a client to reach it.
    #[allow(clippy::too_many_arguments)]
    pub fn build_footprint_item(
        lib_id: &str,
        reference: &str,
        value: &str,
        pads: &[IpcPadDefinition],
        graphics: &[IpcGraphicDefinition],
        fields: &IpcFieldPlacement,
        x: f64,
        y: f64,
        rotation: f64,
        layer: &str,
    ) -> Result<prost_types::Any> {
        let (library_nickname, entry_name) = lib_id
            .split_once(':')
            .context("footprint identifier must use Library:Footprint syntax")?;

        // Refuse an unrepresentable layer here, before a single child is built.
        //
        // KiCAD 10.0.5 does not validate the scalar layer field on an incoming
        // item: it indexes its layer bitset with whatever value arrives, so a
        // `BL_UNDEFINED` is answered with an access violation that kills the
        // process and takes the user's unsaved board with it (#237). There is
        // no error to catch downstream — the transport just times out — so the
        // check has to happen while a refusal is still possible.
        crate::builders::try_layer_from_name(layer)
            .with_context(|| format!("footprint '{lib_id}' cannot be placed"))?;
        for pad in pads {
            for name in &pad.layers {
                // `*.Cu`/`*.Mask`/`*.Paste` are KiCAD's own wildcards, expanded
                // below rather than mapped.
                if name.starts_with("*.") {
                    continue;
                }
                crate::builders::try_layer_from_name(name).with_context(|| {
                    format!("footprint '{lib_id}' pad '{}' cannot be placed", pad.number)
                })?;
            }
        }
        for graphic in graphics {
            crate::builders::try_layer_from_name(graphic.layer()).with_context(|| {
                format!(
                    "footprint '{lib_id}' has a {} this build cannot place",
                    graphic.kind()
                )
            })?;
        }

        let text_field = |name: &str, text: &str, local: (f64, f64, f64), visible: bool| {
            // Field text positions come footprint-local from the library and
            // are transformed exactly like pads, so the placed part keeps the
            // library's text layout instead of a synthesized offset that can
            // sit on the part's own silkscreen.
            let (fx, fy, frot) = local;
            let (bx, by) = copperpour_sexp::geometry::transform_pad(fx, fy, x, y, rotation);
            kiapi::board::types::Field {
                id: None,
                name: name.to_string(),
                text: Some(kiapi::board::types::BoardText {
                    id: None,
                    text: Some(kiapi::common::types::Text {
                        position: Some(crate::builders::vec2(bx, by)),
                        attributes: Some(kiapi::common::types::TextAttributes {
                            size: Some(crate::builders::vec2(1.0, 1.0)),
                            angle: Some(kiapi::common::types::Angle {
                                // Turned by hand and not kept upright: #971.
                                value_degrees: readable_text_angle(rotation + frot),
                            }),
                            ..Default::default()
                        }),
                        text: text.to_string(),
                        hyperlink: String::new(),
                    }),
                    layer: crate::builders::layer_from_name(if layer == "B.Cu" {
                        "B.SilkS"
                    } else {
                        "F.SilkS"
                    }) as i32,
                    knockout: false,
                    locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                    parent: None,
                }),
                visible,
            }
        };
        let reference_field = text_field(
            "Reference",
            reference,
            fields.reference_at.unwrap_or((0.0, -1.0, 0.0)),
            true,
        );
        let value_field = text_field(
            "Value",
            value,
            fields.value_at.unwrap_or((0.0, 1.0, 0.0)),
            false,
        );
        let mut child_items: Vec<prost_types::Any> = pads
            .iter()
            .map(|pad| {
                // Canonical KiCAD footprint-local → board transform; see
                // copperpour_sexp::geometry::transform_pad for why the sin terms
                // are not the textbook rotation matrix (Y axis points down).
                let (board_x, board_y) =
                    copperpour_sexp::geometry::transform_pad(pad.x, pad.y, x, y, rotation);
                let mut layers = Vec::new();
                for name in &pad.layers {
                    match name.as_str() {
                        "*.Cu" => layers.extend(3..=34),
                        "*.Mask" => layers.extend([
                            kiapi::board::types::BoardLayer::BlFMask as i32,
                            kiapi::board::types::BoardLayer::BlBMask as i32,
                        ]),
                        "*.Paste" => layers.extend([
                            kiapi::board::types::BoardLayer::BlFPaste as i32,
                            kiapi::board::types::BoardLayer::BlBPaste as i32,
                        ]),
                        name => layers.push(crate::builders::layer_from_name(name) as i32),
                    }
                }
                layers
                    .retain(|layer| *layer != kiapi::board::types::BoardLayer::BlUndefined as i32);
                layers.sort_unstable();
                layers.dedup();

                let shape = match pad.shape.as_str() {
                    _ if pad.custom.is_some() => kiapi::board::types::PadStackShape::PssCustom,
                    "circle" => kiapi::board::types::PadStackShape::PssCircle,
                    "rect" => kiapi::board::types::PadStackShape::PssRectangle,
                    "oval" => kiapi::board::types::PadStackShape::PssOval,
                    "trapezoid" => kiapi::board::types::PadStackShape::PssTrapezoid,
                    "roundrect"
                        if pad.metadata.chamfer_ratio > 0.0
                            || pad.metadata.chamfered_corners.is_some() =>
                    {
                        kiapi::board::types::PadStackShape::PssChamferedrect
                    }
                    "roundrect" => kiapi::board::types::PadStackShape::PssRoundrect,
                    "chamfered_rect" => kiapi::board::types::PadStackShape::PssChamferedrect,
                    _ => kiapi::board::types::PadStackShape::PssRectangle,
                };
                // A custom pad's anchor and primitives, pad-local and
                // unrotated, as KiCad's own GetItems reports them
                // (`custom_pads_ipc.README.md`).
                let (anchor, custom_shapes) = match &pad.custom {
                    Some(custom) => (
                        match custom.anchor {
                            crate::IpcCustomPadAnchor::Circle => {
                                kiapi::board::types::PadStackShape::PssCircle
                            }
                            crate::IpcCustomPadAnchor::Rect => {
                                kiapi::board::types::PadStackShape::PssRectangle
                            }
                        },
                        custom
                            .primitives
                            .iter()
                            .map(crate::builders::pad_primitive)
                            .collect(),
                    ),
                    None => (shape, Vec::new()),
                };
                // Always F_Cu: it is KiCad's ALL_LAYERS sentinel for a
                // PST_NORMAL stack, not a statement about which side the pad
                // is on (that is `layers`). PADSTACK::unpackCopperLayer
                // rejects any other value while the mode is NORMAL, failing
                // the whole deserialization — see #117.
                let copper = kiapi::board::types::PadStackLayer {
                    layer: kiapi::board::types::BoardLayer::BlFCu as i32,
                    shape: shape as i32,
                    size: Some(crate::builders::vec2(pad.size_x, pad.size_y)),
                    corner_rounding_ratio: pad.roundrect_ratio,
                    custom_anchor_shape: anchor as i32,
                    custom_shapes,
                    offset: Some(pad.metadata.offset),
                    trapezoid_delta: pad.metadata.trapezoid_delta,
                    chamfer_ratio: pad.metadata.chamfer_ratio,
                    chamfered_corners: pad.metadata.chamfered_corners,
                    ..Default::default()
                };
                // Every pad gets a drill, a pad without a hole a zero-size
                // one from F.Cu to B.Cu, as KiCad reports it for SMD pads on
                // either side (`c_0603_ipc.README.md`). `PAD::Deserialize`
                // sets the pad's layer from the drill's start layer
                // (`SetLayer( m_padStack.StartLayer() )`, pcbnew/pad.cpp), and
                // `GetPrincipalLayer` returns it for SMD and connector pads:
                // with no drill it was UNDEFINED_LAYER, and KiCad's DRC
                // crashed on it (#1129). F.Cu to B.Cu is also what a pad
                // loaded from a file holds: the parser leaves PADSTACK's
                // default drill layers (pcbnew/padstack.cpp).
                let (diameter, shape) = match pad.drill_x {
                    Some(drill_x) => (
                        crate::builders::vec2(drill_x, pad.drill_y.unwrap_or(drill_x)),
                        if pad.drill_oval {
                            kiapi::board::types::DrillShape::DsOblong
                        } else {
                            kiapi::board::types::DrillShape::DsCircle
                        },
                    ),
                    None => (
                        crate::builders::vec2(0.0, 0.0),
                        kiapi::board::types::DrillShape::DsCircle,
                    ),
                };
                let drill = Some(kiapi::board::types::DrillProperties {
                    start_layer: kiapi::board::types::BoardLayer::BlFCu as i32,
                    end_layer: kiapi::board::types::BoardLayer::BlBCu as i32,
                    diameter: Some(diameter),
                    shape: shape as i32,
                    ..Default::default()
                });
                // A front/inner/back stack names its three entries F_Cu,
                // In1_Cu and B_Cu, in that order, as KiCad's
                // `PADSTACK::Serialize` reports them (`ForEachUniqueLayer`).
                let (stack_type, copper_layers) = match &pad.metadata.front_inner_back {
                    None => (kiapi::board::types::PadStackType::PstNormal, vec![copper]),
                    Some(layers) => {
                        let (mut front, mut back) = if layers.flipped {
                            (layers.back.clone(), copper)
                        } else {
                            (copper, layers.back.clone())
                        };
                        let mut inner = layers.inner.clone();
                        front.layer = kiapi::board::types::BoardLayer::BlFCu as i32;
                        inner.layer = kiapi::board::types::BoardLayer::BlIn1Cu as i32;
                        back.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
                        (
                            kiapi::board::types::PadStackType::PstFrontInnerBack,
                            vec![front, inner, back],
                        )
                    }
                };
                let stack = kiapi::board::types::PadStack {
                    r#type: stack_type as i32,
                    layers,
                    drill,
                    unconnected_layer_removal: pad
                        .metadata
                        .unconnected_layer_removal
                        .unwrap_or(kiapi::board::types::UnconnectedLayerRemoval::UlrKeep)
                        as i32,
                    copper_layers,
                    angle: Some(kiapi::common::types::Angle {
                        value_degrees: rotation + pad.rotation,
                    }),
                    ..Default::default()
                };
                let pad_type = match pad.pad_type.as_str() {
                    "thru_hole" => kiapi::board::types::PadType::PtPth,
                    "np_thru_hole" => kiapi::board::types::PadType::PtNpth,
                    "connect" => kiapi::board::types::PadType::PtEdgeConnector,
                    _ => kiapi::board::types::PadType::PtSmd,
                };
                let item = kiapi::board::types::Pad {
                    number: pad.number.clone(),
                    r#type: pad_type as i32,
                    pad_stack: Some(stack),
                    copper_clearance_override: pad.metadata.clearance,
                    position: Some(crate::builders::vec2(board_x, board_y)),
                    locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                    ..Default::default()
                };
                crate::builders::pack_any(&item, "kiapi.board.types.Pad")
            })
            .collect();
        child_items.extend(
            graphics
                .iter()
                .map(|graphic| build_graphic_child(graphic, x, y, rotation)),
        );
        let definition = kiapi::board::types::Footprint {
            id: Some(kiapi::common::types::LibraryIdentifier {
                library_nickname: library_nickname.to_string(),
                entry_name: entry_name.to_string(),
            }),
            reference_field: Some(reference_field.clone()),
            value_field: Some(value_field.clone()),
            items: child_items,
            ..Default::default()
        };
        let footprint = kiapi::board::types::FootprintInstance {
            position: Some(crate::builders::vec2(x, y)),
            orientation: Some(kiapi::common::types::Angle {
                value_degrees: rotation,
            }),
            layer: crate::builders::layer_from_name(layer) as i32,
            locked: kiapi::common::types::LockedState::LsUnlocked as i32,
            definition: Some(definition),
            reference_field: Some(reference_field),
            value_field: Some(value_field),
            ..Default::default()
        };
        Ok(crate::builders::pack_any(
            &footprint,
            "kiapi.board.types.FootprintInstance",
        ))
    }

    /// Place and verify a footprint instance through the typed KiCad API.
    #[allow(clippy::too_many_arguments)]
    pub fn place_footprint(
        &self,
        board: &Path,
        lib_id: &str,
        reference: &str,
        value: &str,
        pads: &[IpcPadDefinition],
        graphics: &[IpcGraphicDefinition],
        fields: &IpcFieldPlacement,
        x: f64,
        y: f64,
        rotation: f64,
        layer: &str,
    ) -> Result<IpcFootprint> {
        // Target the document matching `board`, not whichever board is first
        // in KiCad's open list — with several boards open, first-document
        // targeting mutates the wrong one (caught in live verification).
        let document = self.find_open_board(board)?;
        self.refuse_existing_footprint_in(&document, reference)?;
        let item = Self::build_footprint_item(
            lib_id, reference, value, pads, graphics, fields, x, y, rotation, layer,
        )?;
        self.create_placed_footprint_in(document, reference, item)
    }

    /// Place an already-built `FootprintInstance` on the open `board` and
    /// verify it by reference.
    ///
    /// For a caller that adds library data [`Self::build_footprint_item`]
    /// does not carry — 3D models, attributes, description — to the item
    /// before it is sent, so that the part arrives complete in one creation
    /// rather than being patched afterwards.
    pub fn place_footprint_item(
        &self,
        board: &Path,
        reference: &str,
        item: prost_types::Any,
    ) -> Result<IpcFootprint> {
        let document = self.find_open_board(board)?;
        self.refuse_existing_footprint_in(&document, reference)?;
        self.create_placed_footprint_in(document, reference, item)
    }

    fn refuse_existing_footprint_in(
        &self,
        document: &kiapi::common::types::DocumentSpecifier,
        reference: &str,
    ) -> Result<()> {
        if self
            .list_footprints_in(document.clone())?
            .iter()
            .any(|footprint| footprint.reference == reference)
        {
            return Err(PreflightRefusal::new(
                PreflightCause::DuplicateReference {
                    reference: reference.to_owned(),
                },
                format!("footprint reference '{reference}' already exists on the board"),
            )
            .into());
        }
        Ok(())
    }

    fn create_placed_footprint_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        item: prost_types::Any,
    ) -> Result<IpcFootprint> {
        let sent: kiapi::board::types::FootprintInstance = unpack_any(&item)?;
        let created = self.create_items_in_returning(document.clone(), vec![item])?;
        let id = verify_after_write(
            "CreateItems",
            &document,
            reference,
            (|| {
                let [item] = created.as_slice() else {
                    anyhow::bail!("creation did not identify exactly one footprint");
                };
                anyhow::ensure!(
                    crate::builders::any_is(item, "kiapi.board.types.FootprintInstance"),
                    "creation returned an unexpected item type"
                );
                let footprint: kiapi::board::types::FootprintInstance = unpack_any(item)?;
                footprint
                    .id
                    .map(|id| id.value)
                    .filter(|id| !id.is_empty())
                    .context("creation did not report the footprint KIID")
            })(),
        )?;
        let readback = self
            .read_footprints_in(document.clone(), Some(&id))
            .and_then(|footprints| {
                let footprint = footprints
                    .into_iter()
                    .next()
                    .context("readback does not list the created footprint")?;
                anyhow::ensure!(
                    footprint.reference == reference,
                    "readback has an unexpected footprint reference"
                );
                let expected_position =
                    point_in_mm(sent.position.context("the placement has no position")?);
                let expected_rotation = sent.orientation.unwrap_or_default().value_degrees;
                let rotation_delta = (footprint.rotation - expected_rotation).rem_euclid(360.0);
                anyhow::ensure!(
                    footprint.position.x == expected_position.x
                        && footprint.position.y == expected_position.y
                        && footprint.layer == layer_enum_to_name(sent.layer)
                        && rotation_delta.min(360.0 - rotation_delta) < 1e-9,
                    "readback has an unexpected footprint pose"
                );
                Ok(footprint)
            });
        verify_after_write(
            "CreateItems",
            &document,
            &format!("footprint '{reference}', KIID '{id}'"),
            readback,
        )
    }

    /// Every item of an exact open board by KIID: each class of board item
    /// listed with `GetItems`, one class per request (#688), but for the
    /// classes `skip` names by response key, which a caller reads by their own
    /// messages (#653).
    ///
    /// A class KiCad declines to list (`AS_BAD_REQUEST`) is named in
    /// `unavailable` with KiCad's answer instead of vanishing from the read.
    /// KiCad 10.0.5 declines tables and generators; KiCad 10.0.7+ lists tables
    /// as `kiapi.board.types.Table` and still declines generators. Generators
    /// have no message in the bundled protocol yet, so a KiCad that lists them
    /// is reported too, with how many it listed. Any other failure still fails
    /// the read.
    ///
    /// KiCad 10.0.5 can list a KIID more than once (zones it generates on load
    /// share them). Each KIID is listed once, and the answer says how many
    /// were shared rather than failing the read.
    pub fn list_board_items_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        skip: &[&str],
    ) -> Result<IpcBoardItems> {
        use kiapi::board::types as board;
        use kiapi::common::types::KiCadObjectType as Kind;

        fn kiid<M: Message + Default>(
            item: &prost_types::Any,
            id: impl Fn(&M) -> Option<&kiapi::common::types::Kiid>,
        ) -> Result<String> {
            let message = M::decode(item.value.as_slice())
                .with_context(|| format!("KiCad sent an unreadable {}", item.type_url))?;
            id(&message)
                .map(|id| id.value.clone())
                .filter(|id| !id.is_empty())
                .with_context(|| format!("KiCad sent a {} without a KIID", item.type_url))
        }

        // (GetItems class, the message KiCad answers with, the response key)
        const CLASSES: [(Kind, &str, &str); 12] = [
            (
                Kind::KotPcbFootprint,
                "kiapi.board.types.FootprintInstance",
                "footprints",
            ),
            (
                Kind::KotPcbShape,
                "kiapi.board.types.BoardGraphicShape",
                "shapes",
            ),
            (Kind::KotPcbText, "kiapi.board.types.BoardText", "text"),
            (
                Kind::KotPcbTextbox,
                "kiapi.board.types.BoardTextBox",
                "text_boxes",
            ),
            (Kind::KotPcbTrace, "kiapi.board.types.Track", "tracks"),
            (Kind::KotPcbArc, "kiapi.board.types.Arc", "arcs"),
            (Kind::KotPcbVia, "kiapi.board.types.Via", "vias"),
            (Kind::KotPcbZone, "kiapi.board.types.Zone", "zones"),
            (
                Kind::KotPcbDimension,
                "kiapi.board.types.Dimension",
                "dimensions",
            ),
            (Kind::KotPcbBarcode, "kiapi.board.types.Barcode", "barcodes"),
            (
                Kind::KotPcbReferenceImage,
                "kiapi.board.types.ReferenceImage",
                "reference_images",
            ),
            (Kind::KotPcbTable, "kiapi.board.types.Table", "tables"),
        ];

        // Classes the bundled protocol has no item message for. A generator's
        // own box can reach past anything listed above: on the Jetson demo,
        // 164 of 167 tuning patterns extend up to 3.99 mm beyond their member
        // tracks.
        const UNREADABLE: [(Kind, &str); 1] = [(Kind::KotPcbGenerator, "generators")];

        let mut ids = Vec::new();
        let mut seen = BTreeSet::new();
        let mut listed = std::collections::BTreeMap::new();
        let mut shared_kiid_count = 0;
        let mut unavailable = Vec::new();
        for (kind, message, key) in CLASSES {
            if skip.contains(&key) {
                continue;
            }
            let items = match self.list_class_in(document.clone(), kind, key)? {
                Listed::Items(items) => items,
                Listed::Refused(reason) => {
                    unavailable.push(IpcUnavailableItemClass {
                        class: key.to_string(),
                        reason,
                    });
                    continue;
                }
            };
            for item in &items {
                anyhow::ensure!(
                    crate::builders::any_is(item, message),
                    "KiCad answered a request for {key} with a {}",
                    item.type_url
                );
                let id = match kind {
                    Kind::KotPcbFootprint => {
                        kiid::<board::FootprintInstance>(item, |m| m.id.as_ref())
                    }
                    Kind::KotPcbShape => kiid::<board::BoardGraphicShape>(item, |m| m.id.as_ref()),
                    Kind::KotPcbText => kiid::<board::BoardText>(item, |m| m.id.as_ref()),
                    Kind::KotPcbTextbox => kiid::<board::BoardTextBox>(item, |m| m.id.as_ref()),
                    Kind::KotPcbTrace => kiid::<board::Track>(item, |m| m.id.as_ref()),
                    Kind::KotPcbArc => kiid::<board::Arc>(item, |m| m.id.as_ref()),
                    Kind::KotPcbVia => kiid::<board::Via>(item, |m| m.id.as_ref()),
                    Kind::KotPcbZone => kiid::<board::Zone>(item, |m| m.id.as_ref()),
                    Kind::KotPcbDimension => kiid::<board::Dimension>(item, |m| m.id.as_ref()),
                    Kind::KotPcbBarcode => kiid::<board::Barcode>(item, |m| m.id.as_ref()),
                    Kind::KotPcbReferenceImage => {
                        kiid::<board::ReferenceImage>(item, |m| m.id.as_ref())
                    }
                    Kind::KotPcbTable => kiid::<board::Table>(item, |m| m.id.as_ref()),
                    _ => unreachable!("unhandled board bounds class {kind:?}"),
                }?;
                if seen.insert(id.clone()) {
                    ids.push((key.to_string(), id));
                } else {
                    shared_kiid_count += 1;
                }
            }
            if !items.is_empty() {
                listed.insert(key.to_string(), items.len());
            }
        }
        for (kind, key) in UNREADABLE {
            let reason = match self.list_class_in(document.clone(), kind, key)? {
                Listed::Refused(reason) => reason,
                Listed::Items(items) if items.is_empty() => continue,
                Listed::Items(items) => UnavailableReason::Undecodable {
                    listed_count: items.len(),
                },
            };
            unavailable.push(IpcUnavailableItemClass {
                class: key.to_string(),
                reason,
            });
        }
        Ok(IpcBoardItems {
            ids,
            listed,
            shared_kiid_count,
            unavailable,
        })
    }

    /// Measure every item of an exact open board (#688).
    ///
    /// KiCad answers `GetBoundingBox` only for the KIIDs a request names: an
    /// empty list returns no boxes on every board (measured on KiCad 10.0.5),
    /// which is how this read used to report an empty board for all of them.
    /// So every item is listed by [`Self::list_board_items_in`], and every
    /// KIID is measured in one `BBM_ITEM_ONLY` request through
    /// [`Self::get_item_boxes_in`], which requires exactly one box back for
    /// each.
    ///
    /// `BBM_ITEM_ONLY` leaves a footprint's text out of its box: board extents
    /// mean board geometry, and footprint text can sit tens of millimetres off
    /// a real board.
    pub fn get_board_bounds_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcBoardBounds> {
        let listed = self.list_board_items_in(document.clone(), &[])?;
        let ids: Vec<String> = listed.ids.into_iter().map(|(_, id)| id).collect();
        let boxes = self.get_item_boxes_in(document, &ids)?;
        let mut extents: Option<IpcBoardExtents> = None;
        for bounds in boxes.values() {
            let (position, size) = (bounds.position.as_ref(), bounds.size.as_ref());
            let (Some(position), Some(size)) = (position, size) else {
                anyhow::bail!("KiCad returned a bounding box without a position or size");
            };
            let (x0, y0) = (
                crate::builders::nm_to_mm(position.x_nm),
                crate::builders::nm_to_mm(position.y_nm),
            );
            let (x1, y1) = (
                crate::builders::nm_to_mm(position.x_nm + size.x_nm),
                crate::builders::nm_to_mm(position.y_nm + size.y_nm),
            );
            extents = Some(match extents {
                None => IpcBoardExtents {
                    min: IpcVector2 { x: x0, y: y0 },
                    max: IpcVector2 { x: x1, y: y1 },
                },
                Some(e) => IpcBoardExtents {
                    min: IpcVector2 {
                        x: e.min.x.min(x0),
                        y: e.min.y.min(y0),
                    },
                    max: IpcVector2 {
                        x: e.max.x.max(x1),
                        y: e.max.y.max(y1),
                    },
                },
            });
        }
        Ok(IpcBoardBounds {
            extents,
            measured: listed.listed,
            shared_kiid_count: listed.shared_kiid_count,
            unavailable: listed.unavailable,
        })
    }

    /// List one class for [`Self::list_board_items_in`], separating KiCad's
    /// refusal of the class from a failure of the read.
    fn list_class_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        kind: kiapi::common::types::KiCadObjectType,
        key: &str,
    ) -> Result<Listed> {
        match self.get_items_of_types_in(document, &[kind]) {
            Ok(items) => Ok(Listed::Items(items)),
            Err(error) => match ApiStatusError::from_error(&error) {
                Some(status)
                    if status.code == kiapi::common::ApiStatusCode::AsBadRequest as i32 =>
                {
                    Ok(Listed::Refused(UnavailableReason::Refused {
                        status: status.code_name.clone(),
                        message: status.message.clone(),
                    }))
                }
                _ => Err(error.context(format!("KiCad did not list the board's {key}"))),
            },
        }
    }

    /// Get enabled layers.
    pub fn get_layers(&self) -> Result<Vec<IpcLayer>> {
        self.get_layers_in(self.get_board_document()?)
    }

    /// As [`Self::get_layers`], targeting a specific open document.
    pub fn get_layers_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcLayer>> {
        Ok(self.get_enabled_layers_in(document)?.layers)
    }

    /// As [`Self::get_layers_in`], keeping the copper count KiCad reports
    /// beside the layer list instead of leaving callers to derive it.
    pub fn get_enabled_layers_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEnabledLayers> {
        let cmd = kiapi::board::commands::GetBoardEnabledLayers {
            board: Some(document),
        };
        let resp_any = self.send_command(&cmd, "kiapi.board.commands.GetBoardEnabledLayers")?;
        // No board has zero enabled layers — Edge.Cuts and the courtyards
        // cannot be disabled. An `AS_OK` with no body is KiCad declining to
        // answer, and returning it as an empty stackup would report that
        // non-answer as the board's live layer set.
        let Some(any) = resp_any else {
            anyhow::bail!("KiCad returned no enabled-layer set for the requested board");
        };
        let resp: kiapi::board::commands::BoardEnabledLayersResponse = unpack_any(&any)?;
        let layers = resp
            .layers
            .iter()
            .map(|&l| {
                let bl = kiapi::board::types::BoardLayer::try_from(l)
                    .unwrap_or(kiapi::board::types::BoardLayer::BlUndefined);
                IpcLayer {
                    name: bl
                        .as_str_name()
                        .trim_start_matches("BL_")
                        .replace('_', ".")
                        .to_string(),
                    id: l,
                    kind: String::new(),
                    display_name: None,
                }
            })
            .collect();
        Ok(IpcEnabledLayers {
            copper_layer_count: resp.copper_layer_count,
            layers,
        })
    }

    /// As [`Self::get_enabled_layers_in`], also resolving the name KiCad shows
    /// for each layer, within [`LAYER_NAME_BUDGET`].
    ///
    /// `GetBoardEnabledLayers` answers with layer ids only, and the name a user
    /// sees may be a rename held in the editor. `GetBoardLayerName` is the only
    /// command that knows it, and it takes one layer per call, so the round
    /// trips are KiCad's shape rather than a choice.
    pub fn get_enabled_layers_with_names_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEnabledLayers> {
        self.get_enabled_layers_named_within(document, LAYER_NAME_BUDGET)
    }

    /// The same, with an explicit budget for the name lookups — for a caller
    /// on a tighter deadline than [`LAYER_NAME_BUDGET`], and for tests, which
    /// can exhaust it without waiting on a wedged KiCad.
    ///
    /// `budget` bounds the waiting, not merely the starting: the lookups stop
    /// once it is spent, and each one that does start waits at most what is
    /// left of it.
    pub fn get_enabled_layers_named_within(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        budget: std::time::Duration,
    ) -> Result<IpcEnabledLayers> {
        let mut enabled = self.get_enabled_layers_in(document.clone())?;
        let deadline = std::time::Instant::now() + budget;
        for (resolved, layer) in enabled.layers.iter_mut().enumerate() {
            // Every command opens its own socket, and each one of these is a
            // whole round trip, so at the default receive timeout a KiCad that
            // stops answering partway through a full stackup would hold this
            // read for a quarter of an hour. The names are a nicety — the
            // canonical name is always there — so they get a budget.
            //
            // The budget has to be the receive timeout too, not just the
            // gate on starting another lookup: a lookup begun a millisecond
            // before the deadline would otherwise wait out the default
            // 30 s on its own, and overrun the bound by three times over.
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                tracing::warn!(
                    named = resolved,
                    unnamed = enabled.layers.len() - resolved,
                    budget_secs = budget.as_secs_f64(),
                    "KiCad is answering layer-name lookups too slowly; reporting the canonical \
                     name for the rest"
                );
                break;
            }
            match self.get_board_layer_name_within(document.clone(), layer.id, remaining) {
                Ok(name) => layer.display_name = Some(name),
                // A KiCad that declines one layer's name has still answered,
                // and the enabled set it gave is good. Leaving `display_name`
                // unset says so, and beats failing a whole live read over one
                // cosmetic lookup — callers fall back to the canonical name.
                Err(error) if !crate::is_transport_unreachable(&error) => {
                    tracing::warn!(
                        layer = layer.id,
                        error = %error,
                        "KiCad did not name this board layer; reporting its canonical name"
                    );
                }
                // A transport that died mid-loop is different in kind: the
                // editor may be gone, so the partial read must not be dressed
                // up as a complete live answer.
                Err(error) => return Err(error),
            }
        }
        Ok(enabled)
    }

    /// The name KiCad shows for one layer of an open board — the canonical
    /// spelling, or the user's rename of it.
    pub fn get_board_layer_name_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        layer: i32,
    ) -> Result<String> {
        self.get_board_layer_name_within(document, layer, COMMAND_RECV_TIMEOUT)
    }

    /// As [`Self::get_board_layer_name_in`], waiting at most `recv_timeout`
    /// for the reply — the remaining share of a caller's naming budget.
    fn get_board_layer_name_within(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        layer: i32,
        recv_timeout: std::time::Duration,
    ) -> Result<String> {
        let cmd = kiapi::board::commands::GetBoardLayerName {
            board: Some(document),
            layer,
        };
        let resp: kiapi::board::commands::BoardLayerNameResponse = unpack_required(
            self.send_command_within(&cmd, "kiapi.board.commands.GetBoardLayerName", recv_timeout)?,
            "GetBoardLayerName",
        )?;
        Ok(resp.name)
    }

    /// The requested board's physical stackup, top to bottom, through
    /// `GetBoardStackup`.
    ///
    /// KiCad serves the board's own stackup, or its default one when the board
    /// defines none, and the answer does not say which. KiCad 10 declares
    /// `UpdateBoardStackup` but does not implement it, so this is read-only.
    pub fn get_board_stackup_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcBoardStackup> {
        let any = self.get_board_stackup_response_in(document)?;
        let resp: kiapi::board::commands::BoardStackupResponse = unpack_any(&any)?;
        let stackup = resp
            .stackup
            .context("KiCad's BoardStackupResponse carries no stackup")?;
        Ok(stackup_from_proto(&stackup))
    }

    /// KiCad's `GetBoardStackup` answer for the requested board as KiCad sent
    /// it, checked to be a `BoardStackupResponse` and not decoded, as
    /// [`Self::get_items_in`] returns items. A capture of KiCad's own message
    /// is taken from this.
    pub fn get_board_stackup_response_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<prost_types::Any> {
        let cmd = kiapi::board::commands::GetBoardStackup {
            board: Some(document),
        };
        let resp_any = self.send_command(&cmd, "kiapi.board.commands.GetBoardStackup")?;
        // Every board has copper, so an `AS_OK` with no body is KiCad declining
        // to answer, not a board without a stackup.
        let Some(any) = resp_any else {
            anyhow::bail!("KiCad returned no stackup for the requested board");
        };
        if !crate::builders::any_is(&any, "kiapi.board.commands.BoardStackupResponse") {
            anyhow::bail!(
                "KiCad answered GetBoardStackup with '{}', not a BoardStackupResponse",
                any.type_url
            );
        }
        Ok(any)
    }

    /// Run an arbitrary tool action in KiCAD (e.g. to trigger a refresh).
    pub fn run_action(&self, action: &str) -> Result<()> {
        let cmd = kiapi::common::commands::RunAction {
            action: action.to_string(),
        };
        self.send_command(&cmd, "kiapi.common.commands.RunAction")?;
        Ok(())
    }
}

// ─── Pad nets, vias and custom footprint fields ─────────────────────────────

/// The fields every KiCad footprint carries. A custom field may not take one
/// of these names: the footprint would then hold two fields called, say,
/// "Value", and each reader would see whichever it found first.
pub const MANDATORY_FOOTPRINT_FIELDS: &[&str] = &[
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];

impl KiCadIpcClient {
    /// Every via on one exact open board, as KiCad holds it.
    pub fn get_vias_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcVia>> {
        let items =
            self.get_items_in(document, kiapi::common::types::KiCadObjectType::KotPcbVia)?;
        items
            .iter()
            // Type-check before decoding, as `get_tracks_in` does: protobuf
            // decoding accepts compatible bytes under the wrong declared type.
            .filter(|item| crate::builders::any_is(item, "kiapi.board.types.Via"))
            .map(|item| {
                kiapi::board::types::Via::decode(item.value.as_slice())
                    .map(|via| ipc_via(&via))
                    .context("KiCad returned an unreadable via")
            })
            .collect()
    }

    /// The via carrying `uuid` on one exact open board, as KiCad's message.
    fn find_via_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        uuid: &str,
    ) -> Result<Option<kiapi::board::types::Via>> {
        Ok(self
            .read_item_inventory::<kiapi::board::types::Via>(
                &document,
                kiapi::common::types::KiCadObjectType::KotPcbVia,
                "kiapi.board.types.Via",
                |via| via.id.as_ref(),
            )?
            .remove(uuid))
    }

    /// Add a through via on `net_name` to an exact open board, then report
    /// the net KiCad actually stored.
    ///
    /// KiCad resolves the net by name on creation, but a via that lands on
    /// copper already carrying another net can be stored on that net instead.
    /// The create response is serialized before KiCad recomputes
    /// connectivity, so only a fresh read-back shows it. A via on the wrong
    /// net is a short the caller never asked for; it is deleted again and
    /// reported rather than left on the board.
    pub fn add_via_verified_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        net_name: &str,
        x: f64,
        y: f64,
        drill: f64,
        pad_size: f64,
    ) -> Result<IpcViaPlacement> {
        let net_code = self.resolve_net_code_in(document.clone(), net_name)?;
        let via = crate::builders::build_via(net_name, net_code, x, y, drill, pad_size);
        let created = self.create_items_in_returning(
            document.clone(),
            vec![crate::builders::pack_any(&via, "kiapi.board.types.Via")],
        )?;
        let kiid = verify_after_write(
            "CreateItems",
            &document,
            &format!("via at ({x}, {y}) on net '{net_name}'"),
            created
                .iter()
                .filter(|item| crate::builders::any_is(item, "kiapi.board.types.Via"))
                .find_map(|item| kiapi::board::types::Via::decode(item.value.as_slice()).ok())
                .and_then(|via| via.id)
                .map(|id| id.value)
                .filter(|id| !id.is_empty())
                .context(
                    "KiCad created the via but did not report its KIID, so the net it stored \
                 cannot be read back",
                ),
        )?;
        let readback = self.find_via_in(document.clone(), &kiid).and_then(|item| {
            let held = item.context("readback does not list the created via")?;
            let net = held.net.as_ref().context("readback has no via net")?;
            if net.name == net_name {
                anyhow::ensure!(
                    held.position == via.position,
                    "readback has an unexpected via position"
                );
            } else {
                anyhow::ensure!(held.position.is_some(), "readback has no via position");
            }
            Ok(ipc_via(&held))
        });
        let stored = verify_after_write(
            "CreateItems",
            &document,
            &format!("via '{kiid}' at ({x}, {y})"),
            readback,
        )?;
        if stored.net_name == net_name {
            return Ok(IpcViaPlacement::Placed(stored));
        }
        let removed = self
            .delete_items_in(document.clone(), vec![kiid.clone()])
            .is_ok()
            && matches!(self.find_via_in(document, &kiid), Ok(None));
        Ok(IpcViaPlacement::NetMismatch {
            requested_net: net_name.to_string(),
            stored,
            removed,
        })
    }

    /// Delete one observed via from the requested board.
    ///
    /// As [`Self::delete_trace_segment_verified`]: `DeleteItems` accepts any
    /// KIID, so the item is first proven to be a via on this board, and a
    /// second read proves it is gone. `None` means no via carries `uuid`, and
    /// nothing was sent.
    pub fn delete_via_verified(&self, requested: &Path, uuid: &str) -> Result<Option<IpcVia>> {
        let document = self.find_open_board(requested)?;
        let Some(via) = self
            .find_via_in(document.clone(), uuid)
            .map_err(delete_inventory_refusal)?
        else {
            return Ok(None);
        };
        self.delete_items_in(document.clone(), vec![uuid.to_string()])?;
        let readback = self.find_via_in(document.clone(), uuid).and_then(|held| {
            anyhow::ensure!(held.is_none(), "via is still present");
            Ok(())
        });
        verify_after_write("DeleteItems", &document, &format!("via '{uuid}'"), readback)?;
        Ok(Some(ipc_via(&via)))
    }

    /// Move one observed via to `(x, y)` on the requested board.
    ///
    /// Only the position changes; drill, size, layers and net are carried
    /// over from KiCad's own message. Moving a via onto copper of another net
    /// can make KiCad store it on that net, so the net is read back too, and
    /// a via that changed net is moved back rather than left shorting.
    pub fn move_via_verified(
        &self,
        requested: &Path,
        uuid: &str,
        x: f64,
        y: f64,
    ) -> Result<IpcViaMove> {
        let document = self.find_open_board(requested)?;
        let Some(original) = self.find_via_in(document.clone(), uuid)? else {
            return Ok(IpcViaMove::NotFound);
        };
        let before = ipc_via(&original);
        let mut moved = original.clone();
        moved.position = Some(crate::builders::vec2(x, y));
        self.update_items_in(
            document.clone(),
            vec![crate::builders::pack_any(&moved, "kiapi.board.types.Via")],
        )?;
        let readback = self.find_via_in(document.clone(), uuid).and_then(|via| {
            let via = via.context("readback does not list the moved via")?;
            anyhow::ensure!(
                via.position == moved.position,
                "readback has an unexpected via position"
            );
            anyhow::ensure!(via.net.is_some(), "readback has no via net");
            Ok(ipc_via(&via))
        });
        let after = verify_after_write(
            "UpdateItems",
            &document,
            &format!("via '{uuid}' toward ({x}, {y})"),
            readback,
        )?;
        if after.net_name == before.net_name {
            return Ok(IpcViaMove::Moved { before, after });
        }
        let restored = self
            .update_items_in(
                document.clone(),
                vec![crate::builders::pack_any(
                    &original,
                    "kiapi.board.types.Via",
                )],
            )
            .is_ok()
            && self
                .find_via_in(document, uuid)
                .ok()
                .flatten()
                .map(|via| ipc_via(&via))
                .as_ref()
                == Some(&before);
        Ok(IpcViaMove::NetChanged {
            before,
            moved: after,
            restored,
        })
    }

    /// Assign `net_name` to every pad numbered `pad_number` on one placed
    /// footprint; an empty name leaves the pads unconnected.
    ///
    /// On a KiCad 10 board without a schematic this is how the netlist is
    /// edited. KiCad resolves the net by name and creates it when the board
    /// has none of that name, which is the same rule copper items follow.
    /// Pads sharing a number are one pin to KiCad, so all of them move
    /// together. The whole footprint is sent back in one undo step and a
    /// fresh read-back is the only evidence of the result.
    pub fn set_pad_net_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        pad_number: &str,
        net_name: &str,
    ) -> Result<IpcPadNetOutcome> {
        let footprint = self.find_footprint_instance_in(document.clone(), reference)?;
        let kiid = footprint
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| PreflightRefusal::missing_footprint_kiid(reference))?;
        let definition = footprint.definition.as_ref().ok_or_else(|| {
            PreflightRefusal::check_failed(format!("footprint '{reference}' carries no definition"))
        })?;
        let mut available = BTreeSet::new();
        let mut changes = Vec::new();
        for item in &definition.items {
            if !crate::builders::any_is(item, "kiapi.board.types.Pad") {
                continue;
            }
            let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).map_err(|error| {
                PreflightRefusal::check_failed(format!(
                    "footprint '{reference}' has an unreadable pad: {error}"
                ))
            })?;
            available.insert(pad.number.clone());
            if pad.number != pad_number {
                continue;
            }
            let uuid = kiid_value(pad.id.clone());
            changes.push(IpcPadNetChange {
                uuid: (!uuid.is_empty()).then_some(uuid),
                number: pad.number.clone(),
                previous_net: pad
                    .net
                    .as_ref()
                    .map(|net| net.name.clone())
                    .unwrap_or_default(),
                net: net_name.to_string(),
            });
        }
        if changes.is_empty() {
            return Ok(IpcPadNetOutcome::NoSuchPad {
                available: available.into_iter().collect(),
            });
        }
        if changes.iter().all(|change| change.previous_net == net_name) {
            return Ok(IpcPadNetOutcome::Applied {
                kiid,
                changes,
                changed: false,
            });
        }

        let mut previous_nets = std::collections::BTreeMap::new();
        for change in &changes {
            let Some(id) = &change.uuid else {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("pad '{pad_number}' of '{reference}' has no KIID"),
                });
            };
            if previous_nets
                .insert(id.as_str(), change.previous_net.as_str())
                .is_some()
            {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("pad {id} is listed more than once"),
                });
            }
        }
        let required = previous_nets.keys().map(|id| id.to_string()).collect();
        let update = self.update_footprint_pads_in(
            document,
            "Set pad net",
            std::slice::from_ref(&kiid),
            &required,
            Vec::new(),
            |_| Ok((Vec::new(), Vec::new())),
            |_, pad| {
                if pad.number != pad_number {
                    return Ok(false);
                }
                let id = kiid_value(pad.id.clone());
                let net = pad.net.as_ref().map_or("", |net| net.name.as_str());
                if previous_nets.remove(id.as_str()) != Some(net) {
                    return Err(FootprintEditTargetError {
                        reason: format!(
                            "pad '{pad_number}' of '{reference}' changed before the write"
                        ),
                    }
                    .into());
                }
                // KiCad resolves the net by name, not by its deprecated code.
                pad.net = Some(kiapi::board::types::Net {
                    code: None,
                    name: net_name.to_string(),
                });
                Ok(true)
            },
        );
        match update {
            Ok(footprint_pads::FootprintPadUpdate::Applied { .. }) => {}
            // Its pads changed between the two reads: nothing was sent.
            Ok(footprint_pads::FootprintPadUpdate::Unchanged) => {
                return Ok(IpcPadNetOutcome::Stale {
                    reason: format!("'{reference}' no longer has a pad numbered '{pad_number}'"),
                })
            }
            Ok(footprint_pads::FootprintPadUpdate::Refused(error)) => {
                return Err(error.context(format!(
                    "KiCad rejected the pad-net update of '{reference}'; a fresh read confirmed \
                     the footprint is unchanged"
                )))
            }
            Ok(footprint_pads::FootprintPadUpdate::Uncertain { mismatches, reason }) => {
                return Ok(IpcPadNetOutcome::Uncertain {
                    reason: if mismatches.is_empty() {
                        reason
                    } else {
                        format!("{reason}: {}", mismatches.join("; "))
                    },
                })
            }
            // Nothing was sent: a refusal, never "uncertain".
            Err(error) => {
                return match error.downcast_ref::<FootprintEditTargetError>() {
                    Some(stale) => Ok(IpcPadNetOutcome::Stale {
                        reason: stale.reason.clone(),
                    }),
                    None => Err(error),
                }
            }
        }
        // The shared readback verified the requested net on every required UUID.
        Ok(IpcPadNetOutcome::Applied {
            kiid,
            changes,
            changed: true,
        })
    }

    /// Add or update one custom field — `LCSC`, `MPN`, anything that is not
    /// a mandatory field — on a placed footprint.
    ///
    /// KiCad's `CreateItems` cannot do the add: a field created with the
    /// footprint as its container is handed to `BOARD::Add`, which files a
    /// `PCB_FIELD` as a board-level drawing rather than a footprint child.
    /// `FOOTPRINT::Deserialize` does read user fields from
    /// `definition.items`, so the footprint is sent back whole with the field
    /// in it, in one undo step. A new field is hidden unless `visible` says
    /// otherwise, sits on the footprint's own Fab layer at its anchor, and is
    /// mirrored on the back like every other back-side text.
    pub fn set_footprint_field_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        reference: &str,
        name: &str,
        value: &str,
        visible: Option<bool>,
    ) -> Result<IpcFootprintFieldOutcome> {
        if name.trim().is_empty() {
            anyhow::bail!("a footprint field needs a non-empty name");
        }
        if let Some(mandatory) = MANDATORY_FOOTPRINT_FIELDS
            .iter()
            .find(|mandatory| mandatory.eq_ignore_ascii_case(name))
        {
            anyhow::bail!(
                "'{mandatory}' is a mandatory footprint field, not a custom one; edit it with \
                 the tool that owns it"
            );
        }
        let mut footprint = self.find_footprint_instance_in(document.clone(), reference)?;
        let kiid = footprint
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| PreflightRefusal::missing_footprint_kiid(reference))?;
        let anchor = footprint.position.unwrap_or_default();
        let on_back = footprint.layer == kiapi::board::types::BoardLayer::BlBCu as i32;
        let definition = footprint.definition.as_mut().ok_or_else(|| {
            PreflightRefusal::check_failed(format!("footprint '{reference}' carries no definition"))
        })?;
        let item_count = definition.items.len();

        let mut previous: Option<(String, bool)> = None;
        for item in definition.items.iter_mut() {
            if !crate::builders::any_is(item, "kiapi.board.types.Field") {
                continue;
            }
            let mut field =
                kiapi::board::types::Field::decode(item.value.as_slice()).map_err(|error| {
                    PreflightRefusal::check_failed(format!(
                        "footprint '{reference}' has an unreadable field: {error}"
                    ))
                })?;
            if field.name != name {
                continue;
            }
            if previous.is_some() {
                return Err(PreflightRefusal::check_failed(format!(
                    "footprint '{reference}' carries more than one field named '{name}'"
                ))
                .into());
            }
            let text = field
                .text
                .as_mut()
                .and_then(|board_text| board_text.text.as_mut())
                .ok_or_else(|| {
                    PreflightRefusal::check_failed(format!(
                        "field '{name}' of '{reference}' carries no text"
                    ))
                })?;
            previous = Some((text.text.clone(), field.visible));
            text.text = value.to_string();
            if let Some(visible) = visible {
                field.visible = visible;
            }
            *item = crate::builders::pack_any(&field, "kiapi.board.types.Field");
        }
        let created = previous.is_none();
        if let Some((old_value, old_visible)) = &previous {
            if old_value == value && visible.is_none_or(|visible| visible == *old_visible) {
                return Ok(IpcFootprintFieldOutcome::Applied(IpcFootprintFieldChange {
                    reference: reference.to_string(),
                    kiid,
                    name: name.to_string(),
                    previous_value: Some(old_value.clone()),
                    value: old_value.clone(),
                    visible: *old_visible,
                    created: false,
                    changed: false,
                }));
            }
        } else {
            let layer = if on_back { "B.Fab" } else { "F.Fab" };
            let field = kiapi::board::types::Field {
                id: None,
                name: name.to_string(),
                text: Some(kiapi::board::types::BoardText {
                    id: None,
                    text: Some(kiapi::common::types::Text {
                        position: Some(anchor),
                        attributes: Some(kiapi::common::types::TextAttributes {
                            size: Some(crate::builders::vec2(1.0, 1.0)),
                            stroke_width: Some(crate::builders::distance(0.15)),
                            angle: Some(kiapi::common::types::Angle { value_degrees: 0.0 }),
                            mirrored: on_back,
                            ..Default::default()
                        }),
                        text: value.to_string(),
                        hyperlink: String::new(),
                    }),
                    layer: crate::builders::layer_from_name(layer) as i32,
                    knockout: false,
                    locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                    parent: None,
                }),
                visible: visible.unwrap_or(false),
            };
            definition
                .items
                .push(crate::builders::pack_any(&field, "kiapi.board.types.Field"));
        }

        let packed = crate::builders::pack_any(&footprint, "kiapi.board.types.FootprintInstance");
        let update_document = document.clone();
        self.run_commit("Set footprint field", move |client| {
            client.update_items_in(update_document, vec![packed])
        })?;

        let after = match self.find_footprint_instance_in(document, reference) {
            Ok(after) => after,
            Err(error) => {
                return Ok(IpcFootprintFieldOutcome::Uncertain {
                    reason: format!(
                        "post-update read-back could not resolve '{reference}': {error:#}"
                    ),
                })
            }
        };
        if after.id.as_ref().map(|id| id.value.as_str()) != Some(kiid.as_str()) {
            return Ok(IpcFootprintFieldOutcome::Uncertain {
                reason: format!("post-update read-back of '{reference}' carries a different KIID"),
            });
        }
        let Some(definition) = after.definition.as_ref() else {
            return Ok(IpcFootprintFieldOutcome::Uncertain {
                reason: format!("post-update read-back of '{reference}' has no definition"),
            });
        };
        let expected_count = item_count + usize::from(created);
        if definition.items.len() != expected_count {
            return Ok(IpcFootprintFieldOutcome::Uncertain {
                reason: format!(
                    "'{reference}' should hold {expected_count} items after the update but read \
                     back {}",
                    definition.items.len()
                ),
            });
        }
        let held = definition
            .items
            .iter()
            .filter(|item| crate::builders::any_is(item, "kiapi.board.types.Field"))
            .filter_map(|item| kiapi::board::types::Field::decode(item.value.as_slice()).ok())
            .find(|field| field.name == name);
        let Some(held) = held else {
            return Ok(IpcFootprintFieldOutcome::Uncertain {
                reason: format!(
                    "KiCad accepted the update but '{reference}' reads back with no field '{name}'"
                ),
            });
        };
        let held_value = held
            .text
            .as_ref()
            .and_then(|board_text| board_text.text.as_ref())
            .map(|text| text.text.clone())
            .unwrap_or_default();
        if held_value != value {
            return Ok(IpcFootprintFieldOutcome::Uncertain {
                reason: format!(
                    "field '{name}' of '{reference}' reads back as '{held_value}', not '{value}'"
                ),
            });
        }
        Ok(IpcFootprintFieldOutcome::Applied(IpcFootprintFieldChange {
            reference: reference.to_string(),
            kiid,
            name: name.to_string(),
            previous_value: previous.map(|(value, _)| value),
            value: held_value,
            visible: held.visible,
            created,
            changed: true,
        }))
    }
}

/// Whether `after` has what `sent` set. KiCad 10.0.6 reads a track back with
/// its parent board and its net by name, without the net code, so the
/// message is not compared whole.
fn holds_edit(after: &kiapi::board::types::Track, sent: &kiapi::board::types::Track) -> bool {
    after.start == sent.start
        && after.end == sent.end
        && after.width == sent.width
        && after.layer == sent.layer
        && after.net.as_ref().map(|net| &net.name) == sent.net.as_ref().map(|net| &net.name)
}

/// A via message as the read-back type, with every field taken from KiCad.
fn ipc_via(via: &kiapi::board::types::Via) -> IpcVia {
    use kiapi::board::types::ViaType;
    let stack = via.pad_stack.as_ref();
    let drill = stack.and_then(|stack| stack.drill.as_ref());
    IpcVia {
        uuid: kiid_value(via.id.clone()),
        net_name: via
            .net
            .as_ref()
            .map(|net| net.name.clone())
            .unwrap_or_default(),
        position: point_in_mm(via.position.unwrap_or_default()),
        drill_mm: drill
            .and_then(|drill| drill.diameter)
            .map(|diameter| nm_to_mm(diameter.x_nm)),
        pad_size_mm: stack
            .and_then(|stack| stack.copper_layers.first())
            .and_then(|layer| layer.size)
            .map(|size| nm_to_mm(size.x_nm)),
        via_type: match ViaType::try_from(via.r#type).ok() {
            Some(ViaType::VtThrough) => Some("through".to_string()),
            Some(ViaType::VtBlindBuried) => Some("blind_buried".to_string()),
            Some(ViaType::VtMicro) => Some("micro".to_string()),
            Some(ViaType::VtBlind) => Some("blind".to_string()),
            Some(ViaType::VtBuried) => Some("buried".to_string()),
            Some(ViaType::VtUnknown) | None => None,
        },
        start_layer: drill.map(|drill| layer_enum_to_name(drill.start_layer).to_string()),
        end_layer: drill.map(|drill| layer_enum_to_name(drill.end_layer).to_string()),
        locked: via.locked == kiapi::common::types::LockedState::LsLocked as i32,
    }
}

/// True when `rotation` keeps axis-aligned shapes axis-aligned.
fn is_cardinal_rotation(rotation_deg: f64) -> bool {
    let r = rotation_deg.rem_euclid(90.0);
    r.abs() < 1e-9 || (90.0 - r).abs() < 1e-9
}

/// Normalize a text angle the way KiCAD keeps labels readable: fold into
/// [0, 360), then flip anything that would read upside down by 180°.
fn readable_text_angle(deg: f64) -> f64 {
    let mut angle = deg.rem_euclid(360.0);
    if angle > 90.0 && angle <= 270.0 {
        angle -= 180.0;
    }
    angle
}

/// Transform one footprint-local graphic into an absolute-board-space child
/// item for a `FootprintInstance` (see [`KiCadIpcClient::build_footprint_item`]).
fn build_graphic_child(
    graphic: &IpcGraphicDefinition,
    x: f64,
    y: f64,
    rotation: f64,
) -> prost_types::Any {
    use crate::builders;
    const SHAPE: &str = "kiapi.board.types.BoardGraphicShape";
    let xf =
        |(px, py): (f64, f64)| copperpour_sexp::geometry::transform_pad(px, py, x, y, rotation);
    match graphic {
        IpcGraphicDefinition::Line {
            start,
            end,
            layer,
            width,
            line_style,
        } => {
            let (x1, y1) = xf(*start);
            let (x2, y2) = xf(*end);
            builders::pack_any(
                &builders::with_line_style(
                    builders::board_segment(layer, *width, x1, y1, x2, y2),
                    *line_style,
                ),
                SHAPE,
            )
        }
        IpcGraphicDefinition::Rect {
            start,
            end,
            layer,
            width,
            line_style,
            filled,
        } => {
            if is_cardinal_rotation(rotation) {
                // A 90°-multiple keeps the rectangle axis-aligned. KiCad keeps
                // the rotated corners in order, so it saves the library's own
                // start and end.
                let (x1, y1) = xf(*start);
                let (x2, y2) = xf(*end);
                builders::pack_any(
                    &builders::with_line_style(
                        builders::board_rectangle(layer, *width, x1, y1, x2, y2, *filled),
                        *line_style,
                    ),
                    SHAPE,
                )
            } else {
                // The Rectangle message is axis-aligned by construction, so a
                // non-cardinal rotation emits the four rotated corners as a
                // polygon — the same degradation EDA_SHAPE::Rotate applies.
                let corners = vec![
                    xf(*start),
                    xf((end.0, start.1)),
                    xf(*end),
                    xf((start.0, end.1)),
                ];
                builders::pack_any(
                    &builders::with_line_style(
                        builders::board_polygon(layer, *width, *filled, &[corners]),
                        *line_style,
                    ),
                    SHAPE,
                )
            }
        }
        IpcGraphicDefinition::Circle {
            center,
            end,
            layer,
            width,
            line_style,
            filled,
        } => {
            // KiCad keeps the library's circumference point and turns it
            // with the footprint, and its library parity check compares that
            // point, not only the radius (`shapeNeedsUpdate` in
            // `drc_test_provider_library_parity.cpp`). A point re-derived as
            // centre + (radius, 0) reads as a changed circle wherever the
            // library's point lies elsewhere, as on TestPoint_THTPad's
            // silkscreen circle.
            builders::pack_any(
                &builders::with_line_style(
                    builders::board_circle_through(layer, *width, xf(*center), xf(*end), *filled),
                    *line_style,
                ),
                SHAPE,
            )
        }
        IpcGraphicDefinition::Arc {
            start,
            mid,
            end,
            layer,
            width,
            line_style,
        } => {
            let (sx, sy) = xf(*start);
            let (mx, my) = xf(*mid);
            let (ex, ey) = xf(*end);
            builders::pack_any(
                &builders::with_line_style(
                    builders::board_arc(layer, *width, sx, sy, mx, my, ex, ey),
                    *line_style,
                ),
                SHAPE,
            )
        }
        IpcGraphicDefinition::Poly {
            points,
            layer,
            width,
            line_style,
            filled,
        } => {
            let transformed: Vec<(f64, f64)> = points.iter().map(|p| xf(*p)).collect();
            builders::pack_any(
                &builders::with_line_style(
                    builders::board_polygon(layer, *width, *filled, &[transformed]),
                    *line_style,
                ),
                SHAPE,
            )
        }
        IpcGraphicDefinition::Text {
            text,
            position,
            rotation: text_rotation,
            layer,
            size,
            stroke_width_mm,
            keep_upright,
            style,
        } => {
            use kiapi::common::types::{HorizontalAlignment, VerticalAlignment};
            let (tx, ty) = xf(*position);
            let mut text = builders::board_text_with_style(
                layer,
                text,
                tx,
                ty,
                *size,
                // KiCad keeps the angle as placed and turns keep-upright
                // text for reading itself.
                (text_rotation + rotation).rem_euclid(360.0),
                builders::BoardTextStyle {
                    stroke_width_mm: *stroke_width_mm,
                    mirror: style.mirrored,
                    bold: style.bold,
                    italic: style.italic,
                },
            );
            if let Some(attributes) = text.text.as_mut().and_then(|text| text.attributes.as_mut()) {
                // KiCad loads footprint text as multiline.
                attributes.multiline = true;
                attributes.keep_upright = *keep_upright;
                attributes.line_spacing = style.line_spacing;
                attributes.size = Some(builders::vec2(style.width.unwrap_or(*size), *size));
                attributes.horizontal_alignment = match style.horizontal {
                    crate::IpcTextHorizontal::Left => HorizontalAlignment::HaLeft,
                    crate::IpcTextHorizontal::Center => HorizontalAlignment::HaCenter,
                    crate::IpcTextHorizontal::Right => HorizontalAlignment::HaRight,
                } as i32;
                attributes.vertical_alignment = match style.vertical {
                    crate::IpcTextVertical::Top => VerticalAlignment::VaTop,
                    crate::IpcTextVertical::Center => VerticalAlignment::VaCenter,
                    crate::IpcTextVertical::Bottom => VerticalAlignment::VaBottom,
                } as i32;
            }
            builders::pack_any(&text, "kiapi.board.types.BoardText")
        }
    }
}

fn header_for(
    document: kiapi::common::types::DocumentSpecifier,
) -> kiapi::common::types::ItemHeader {
    kiapi::common::types::ItemHeader {
        document: Some(document),
        container: None,
        field_mask: None,
    }
}

fn board_document_path(document: &kiapi::common::types::DocumentSpecifier) -> Option<PathBuf> {
    use kiapi::common::types::document_specifier::Identifier;

    let Identifier::BoardFilename(filename) = document.identifier.as_ref()? else {
        return None;
    };
    let path = PathBuf::from(filename);
    if path.is_absolute() {
        return Some(path);
    }
    document
        .project
        .as_ref()
        .filter(|project| !project.path.is_empty())
        .map(|project| PathBuf::from(&project.path).join(&path))
        .or(Some(path))
}

fn editor_document_from_specifier(
    expected: IpcEditorKind,
    document: kiapi::common::types::DocumentSpecifier,
) -> Result<IpcEditorDocument> {
    use kiapi::common::types::document_specifier::Identifier;

    let expected_type = match expected {
        IpcEditorKind::Schematic => kiapi::common::types::DocumentType::DoctypeSchematic,
        IpcEditorKind::Pcb => kiapi::common::types::DocumentType::DoctypePcb,
    };
    if document.r#type != expected_type as i32 {
        return Err(anyhow::Error::new(IpcDocumentObservationError {
            editor: expected,
            reason: format!(
                "requested {}, observed {}",
                expected_type.as_str_name(),
                kiapi::common::types::DocumentType::try_from(document.r#type)
                    .map(|kind| kind.as_str_name().to_string())
                    .unwrap_or_else(|_| document.r#type.to_string())
            ),
        }));
    }

    let project = document.project.as_ref().map(|project| IpcProjectIdentity {
        name: project.name.clone(),
        path: project.path.clone(),
    });
    let (document_path, sheet_instance_path) = match (expected, document.identifier.as_ref()) {
        (IpcEditorKind::Pcb, Some(Identifier::BoardFilename(filename))) if !filename.is_empty() => {
            (
                board_document_path(&document).map(|path| path.display().to_string()),
                None,
            )
        }
        (IpcEditorKind::Schematic, Some(Identifier::SheetPath(path)))
            if !path.path.is_empty() && path.path.iter().all(|id| !id.value.is_empty()) =>
        {
            (
                None,
                Some(IpcSheetInstancePath {
                    kiids: path.path.iter().map(|id| id.value.clone()).collect(),
                    human_readable: path.path_human_readable.clone(),
                }),
            )
        }
        // KiCad 10.x's schematic shape: the sheet's file name where a board's
        // would go, and no project. Unsupported, not malformed (#771).
        (IpcEditorKind::Schematic, Some(Identifier::BoardFilename(filename)))
            if !filename.is_empty()
                && project
                    .as_ref()
                    .is_none_or(|project| project.name.is_empty() && project.path.is_empty()) =>
        {
            return Err(anyhow::Error::new(IpcEditorIdentityUnsupported {
                editor: expected,
                kicad_version: None,
            }));
        }
        _ => {
            return Err(anyhow::Error::new(IpcDocumentObservationError {
                editor: expected,
                reason: "missing or empty document identifier".to_string(),
            }));
        }
    };

    Ok(IpcEditorDocument {
        editor: expected,
        project,
        document_path,
        sheet_instance_path,
    })
}

fn selection_document_identity_matches(
    requested: &IpcEditorDocument,
    observed: &IpcEditorDocument,
) -> bool {
    if requested.editor != observed.editor || requested.project != observed.project {
        return false;
    }
    match requested.editor {
        IpcEditorKind::Pcb => {
            requested.document_path.is_some()
                && requested.document_path == observed.document_path
                && requested.sheet_instance_path.is_none()
        }
        IpcEditorKind::Schematic => {
            requested.document_path.is_none()
                && requested
                    .sheet_instance_path
                    .as_ref()
                    .is_some_and(|requested_path| {
                        observed
                            .sheet_instance_path
                            .as_ref()
                            .is_some_and(|observed_path| {
                                requested_path.kiids == observed_path.kiids
                            })
                    })
        }
    }
}

fn selection_target_error(
    kind: IpcSelectionObservationErrorKind,
    requested: &IpcEditorDocument,
    candidates: Vec<String>,
    reason: &str,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionObservationError {
        kind,
        editor: requested.editor,
        requested: editor_document_label(requested),
        candidates,
        reason: reason.to_string(),
    })
}

fn editor_document_label(document: &IpcEditorDocument) -> String {
    let project = document
        .project
        .as_ref()
        .map(|project| format!("{} at {}", project.name, project.path))
        .unwrap_or_else(|| "standalone project".to_string());
    match document.editor {
        IpcEditorKind::Pcb => format!(
            "PCB {} in {project}",
            document
                .document_path
                .as_deref()
                .unwrap_or("<missing path>")
        ),
        IpcEditorKind::Schematic => format!(
            "schematic sheet {} in {project}",
            document
                .sheet_instance_path
                .as_ref()
                .map(|path| {
                    if path.human_readable.is_empty() {
                        path.kiids.join("/")
                    } else {
                        path.human_readable.clone()
                    }
                })
                .unwrap_or_else(|| "<missing instance path>".to_string())
        ),
    }
}

fn document_specifier_label(document: &kiapi::common::types::DocumentSpecifier) -> String {
    let editor = match kiapi::common::types::DocumentType::try_from(document.r#type) {
        Ok(kiapi::common::types::DocumentType::DoctypeSchematic) => IpcEditorKind::Schematic,
        _ => IpcEditorKind::Pcb,
    };
    editor_document_from_specifier(editor, document.clone())
        .map(|document| editor_document_label(&document))
        .unwrap_or_else(|_| "malformed live document".to_string())
}

fn decode_selected_object(
    editor: IpcEditorKind,
    item: &prost_types::Any,
) -> Result<IpcSelectedObject> {
    let protocol_type = crate::builders::any_type_name(item);
    macro_rules! selected {
        ($message:ty, $kind:literal, $id:expr) => {{
            let decoded: $message = unpack_any(item).map_err(|error| {
                malformed_selected_object(editor, protocol_type, format!("decode failed: {error}"))
            })?;
            selected_object_from_id(editor, protocol_type, $kind, $id(&decoded))
        }};
    }

    match protocol_type {
        "kiapi.board.types.FootprintInstance" => selected!(
            kiapi::board::types::FootprintInstance,
            "pcb_footprint",
            |value: &kiapi::board::types::FootprintInstance| value.id.clone()
        ),
        "kiapi.board.types.Pad" => selected!(
            kiapi::board::types::Pad,
            "pcb_pad",
            |value: &kiapi::board::types::Pad| value.id.clone()
        ),
        "kiapi.board.types.BoardGraphicShape" => selected!(
            kiapi::board::types::BoardGraphicShape,
            "pcb_shape",
            |value: &kiapi::board::types::BoardGraphicShape| value.id.clone()
        ),
        "kiapi.board.types.BoardText" => selected!(
            kiapi::board::types::BoardText,
            "pcb_text",
            |value: &kiapi::board::types::BoardText| value.id.clone()
        ),
        "kiapi.board.types.BoardTextBox" => selected!(
            kiapi::board::types::BoardTextBox,
            "pcb_text_box",
            |value: &kiapi::board::types::BoardTextBox| value.id.clone()
        ),
        "kiapi.board.types.Track" => selected!(
            kiapi::board::types::Track,
            "pcb_trace",
            |value: &kiapi::board::types::Track| value.id.clone()
        ),
        "kiapi.board.types.Via" => selected!(
            kiapi::board::types::Via,
            "pcb_via",
            |value: &kiapi::board::types::Via| value.id.clone()
        ),
        "kiapi.board.types.Arc" => selected!(
            kiapi::board::types::Arc,
            "pcb_arc",
            |value: &kiapi::board::types::Arc| value.id.clone()
        ),
        "kiapi.board.types.Dimension" => selected!(
            kiapi::board::types::Dimension,
            "pcb_dimension",
            |value: &kiapi::board::types::Dimension| value.id.clone()
        ),
        "kiapi.board.types.Zone" => selected!(
            kiapi::board::types::Zone,
            "pcb_zone",
            |value: &kiapi::board::types::Zone| value.id.clone()
        ),
        "kiapi.board.types.Group" => selected!(
            kiapi::board::types::Group,
            "pcb_group",
            |value: &kiapi::board::types::Group| value.id.clone()
        ),
        "kiapi.board.types.Field" => selected!(
            kiapi::board::types::Field,
            "pcb_field",
            |value: &kiapi::board::types::Field| value
                .text
                .as_ref()
                .and_then(|text| text.id.clone())
        ),
        "kiapi.schematic.types.Line" => selected!(
            kiapi::schematic::types::Line,
            "schematic_line",
            |value: &kiapi::schematic::types::Line| value.id.clone()
        ),
        "kiapi.schematic.types.LocalLabel" => selected!(
            kiapi::schematic::types::LocalLabel,
            "schematic_label",
            |value: &kiapi::schematic::types::LocalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.GlobalLabel" => selected!(
            kiapi::schematic::types::GlobalLabel,
            "schematic_global_label",
            |value: &kiapi::schematic::types::GlobalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.HierarchicalLabel" => selected!(
            kiapi::schematic::types::HierarchicalLabel,
            "schematic_hierarchical_label",
            |value: &kiapi::schematic::types::HierarchicalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.DirectiveLabel" => selected!(
            kiapi::schematic::types::DirectiveLabel,
            "schematic_directive_label",
            |value: &kiapi::schematic::types::DirectiveLabel| value.id.clone()
        ),
        _ => Err(anyhow::Error::new(IpcSelectionObservationError {
            kind: IpcSelectionObservationErrorKind::UnsupportedObjectType,
            editor,
            requested: protocol_type.to_string(),
            candidates: Vec::new(),
            reason: "the bundled stable KiCad protocol cannot decode this selected object type"
                .to_string(),
        })),
    }
}

fn selected_object_from_id(
    editor: IpcEditorKind,
    protocol_type: &str,
    object_type: &str,
    id: Option<kiapi::common::types::Kiid>,
) -> Result<IpcSelectedObject> {
    let Some(id) = id.filter(|id| !id.value.is_empty()) else {
        return Err(malformed_selected_object(
            editor,
            protocol_type,
            "selected object has no stable KIID".to_string(),
        ));
    };
    Ok(IpcSelectedObject {
        kiid: id.value,
        object_type: object_type.to_string(),
        protocol_type: protocol_type.to_string(),
    })
}

fn malformed_selected_object(
    editor: IpcEditorKind,
    protocol_type: &str,
    reason: String,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionObservationError {
        kind: IpcSelectionObservationErrorKind::MalformedSelectedObject,
        editor,
        requested: protocol_type.to_string(),
        candidates: Vec::new(),
        reason,
    })
}

fn selection_kiids(observation: &IpcSelectionObservation) -> Vec<String> {
    let mut kiids = observation
        .selected_objects
        .iter()
        .map(|object| object.kiid.clone())
        .collect::<Vec<_>>();
    kiids.sort();
    kiids
}

fn selection_mutation_error(
    operation: IpcSelectionMutation,
    requested_kiids: &[String],
    before_kiids: Vec<String>,
    after_kiids: Vec<String>,
    kind: IpcSelectionMutationErrorKind,
    reason: &str,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionMutationError {
        kind,
        operation,
        requested_kiids: requested_kiids.to_vec(),
        before_kiids,
        after_kiids,
        reason: reason.to_string(),
    })
}

fn editor_capabilities(
    editor: IpcEditorKind,
    version: &IpcKiCadVersion,
    addressable: bool,
) -> IpcEditorCapabilities {
    let available = |source: &str| IpcCapability {
        availability: IpcCapabilityAvailability::Available,
        evidence_source: source.to_string(),
        reason: None,
    };
    let unsupported = |source: &str, reason: &str| IpcCapability {
        availability: IpcCapabilityAvailability::Unsupported,
        evidence_source: source.to_string(),
        reason: Some(reason.to_string()),
    };

    let documents = if addressable {
        available("kicad_ipc_runtime_probe")
    } else {
        unsupported(
            "kicad_ipc_runtime_probe",
            "the configured endpoint did not handle this editor's document query",
        )
    };
    let selection = if addressable && version.major >= 10 {
        available("kicad_version_and_typed_protocol")
    } else {
        unsupported(
            "kicad_version_and_typed_protocol",
            "selection requires an addressable KiCad 10-or-newer editor endpoint",
        )
    };
    let no_active_context = unsupported(
        "copperpour_bundled_kicad_protocol",
        "no stable typed active-frame, active-document, or active-sheet query is available",
    );
    let no_activation = unsupported(
        "copperpour_bundled_kicad_protocol",
        match editor {
            IpcEditorKind::Schematic => {
                "no stable typed exact schematic/sheet activation command is available"
            }
            IpcEditorKind::Pcb => "no stable typed exact PCB activation command is available",
        },
    );
    let no_reveal = unsupported(
        "copperpour_bundled_kicad_protocol",
        "selection is typed, but reveal/center/fit has no stable typed command",
    );
    let cross_probe = if addressable && version.major >= 10 {
        available("copperpour_saved_structure_and_typed_live_context")
    } else {
        unsupported(
            "copperpour_saved_structure_and_typed_live_context",
            "cross-probe resolution requires an addressable KiCad 10-or-newer editor endpoint",
        )
    };

    IpcEditorCapabilities {
        observe_documents: documents,
        observe_active_context: no_active_context,
        read_selection: selection.clone(),
        mutate_selection: selection,
        activate_document: no_activation.clone(),
        activate_sheet: no_activation,
        reveal_object: no_reveal.clone(),
        center_object: no_reveal.clone(),
        fit_view: no_reveal,
        cross_probe,
    }
}

fn board_document_label(document: &kiapi::common::types::DocumentSpecifier) -> String {
    board_document_identity(document)
        .map(|path| display_path(&path))
        .unwrap_or_else(|reason| format!("<unidentified PCB document: {reason}>"))
}

fn board_document_labels(documents: &[kiapi::common::types::DocumentSpecifier]) -> Vec<String> {
    documents.iter().map(board_document_label).collect()
}

/// Resolve exactly one requested board while retaining #407's safety rule:
/// absence is only proven when every reported document identity is readable.
fn select_requested_board(
    documents: &[kiapi::common::types::DocumentSpecifier],
    requested: &Path,
) -> std::result::Result<kiapi::common::types::DocumentSpecifier, BoardTargetError> {
    let requested_label = display_path(requested);
    if documents.is_empty() {
        return Err(BoardTargetError::NoOpenDocuments {
            requested: requested_label,
        });
    }

    let requested_identity = comparable_identity(requested).map_err(|reason| {
        BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label.clone(),
            reasons: vec![format!(
                "requested path {reason}, so it cannot be compared with KiCad's documents"
            )],
        }
    })?;
    let identities = documents
        .iter()
        .map(board_document_identity)
        .collect::<Vec<_>>();
    let matched = identities
        .iter()
        .enumerate()
        .filter(|(_, identity)| {
            identity
                .as_ref()
                .is_ok_and(|path| *path == requested_identity)
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();

    match matched.as_slice() {
        [index] => return Ok(documents[*index].clone()),
        [] => {}
        _ => {
            return Err(BoardTargetError::AmbiguousDocument {
                requested: requested_label,
                candidates: matched
                    .iter()
                    .map(|index| board_document_label(&documents[*index]))
                    .collect(),
            })
        }
    }

    let unresolved = identities
        .iter()
        .filter_map(|identity| identity.as_ref().err().cloned())
        .collect::<Vec<_>>();
    if !unresolved.is_empty() {
        return Err(BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label,
            reasons: unresolved,
        });
    }

    let open = identities
        .iter()
        .filter_map(|identity| identity.as_ref().ok())
        .collect::<Vec<_>>();
    if let Some(duplicated) = first_duplicate(&open) {
        return Err(BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label,
            reasons: vec![format!(
                "KiCad reports '{}' open more than once",
                display_path(duplicated)
            )],
        });
    }

    Err(BoardTargetError::WrongDocument {
        requested: requested_label,
        open_documents: open.iter().map(|path| display_path(path)).collect(),
    })
}

/// One open PCB document as a path that can be compared with a requested
/// board, or the reason it cannot be.
///
/// The reason is returned rather than logged because it is the whole point: an
/// identity that cannot be compared has to reach the decision, or absence gets
/// concluded from a list that was never read (#426).
///
/// KiCad's own contract is a bare filename plus the project directory —
/// `board_filename` is documented as "a PCB with a given filename, e.g.
/// `board.kicad_pcb`", with `ProjectSpecifier.path` supplying the directory —
/// so a bare name *with* a project path is the ordinary case, and a bare name
/// *without* one is a record Copperpour cannot place on disk.
fn board_document_identity(
    document: &kiapi::common::types::DocumentSpecifier,
) -> std::result::Result<PathBuf, String> {
    use kiapi::common::types::document_specifier::Identifier;

    let filename = match document.identifier.as_ref() {
        Some(Identifier::BoardFilename(filename)) => filename,
        Some(Identifier::LibId(_)) => {
            return Err("a PCB document identified by a library id".to_string())
        }
        Some(Identifier::SheetPath(_)) => {
            return Err("a PCB document identified by a sheet path".to_string())
        }
        None => return Err("a PCB document that reports no identifier".to_string()),
    };
    if filename.trim().is_empty() {
        return Err("a PCB document with an empty board filename".to_string());
    }

    let path = PathBuf::from(filename);
    let absolute = if path.is_absolute() {
        path
    } else {
        match document.project.as_ref().map(|project| &project.path) {
            Some(project_path) if Path::new(project_path).is_absolute() => {
                Path::new(project_path).join(&path)
            }
            _ => {
                return Err(format!(
                    "the bare filename '{filename}' with no project directory"
                ))
            }
        }
    };
    comparable_identity(&absolute).map_err(|reason| format!("'{filename}' {reason}"))
}

/// An absolute path reduced to the form two paths can be compared in, or the
/// reason the filesystem could not say.
///
/// A path that does not exist is still comparable — it is normalized
/// lexically, so a board deleted out from under an open editor still compares
/// equal to itself. Any *other* failure (a permission denied on a parent
/// directory, a symlink loop) means the two paths might name one file and
/// might not, which is exactly the case that must fail closed rather than
/// resolve to "different".
fn comparable_identity(path: &Path) -> std::result::Result<PathBuf, String> {
    match path.canonicalize() {
        Ok(resolved) => Ok(resolved),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(lexically_normalized(path))
        }
        Err(error) => Err(format!("cannot be resolved on this filesystem: {error}")),
    }
}

/// `.` and `..` removed without touching the filesystem. Only used for paths
/// that do not exist, where `canonicalize` cannot do it.
fn lexically_normalized(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The first identity that appears twice, if any. KiCad opening one board
/// twice is not a list Copperpour models, so it is not one absence can be read
/// from either.
fn first_duplicate<'a>(paths: &[&'a PathBuf]) -> Option<&'a PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths.iter().copied().find(|path| !seen.insert(*path))
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use nng::options::Options;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, Debug)]
    enum Scenario {
        Success,
        Late,
        Exhausted,
        DropFailed,
        DropWrongReplyType,
        Changed,
        TargetChanged,
        Malformed,
        PublishLate,
        CleanupSlow,
        WrongSnapshot,
        ObserveFailed,
        BeginLate,
    }

    // Every scenario gets a second or more of margin on every side, so a
    // stalled runner can't make a prompt reply late, a late one prompt, or a
    // late one miss the budget (Copperpour/Copperpour#166,
    // Copperpour/Copperpour#175).
    const RECEIVE_TIMEOUT: Duration = Duration::from_secs(1);
    const BUDGET: Duration = Duration::from_secs(2);
    /// A reply that lands after the receive timeout.
    const LATE: Duration = Duration::from_secs(2);
    /// A reply that misses every window; cut short once the client returns.
    const HUNG: Duration = Duration::from_secs(30);

    fn exercise(scenario: Scenario) -> (Result<()>, Vec<String>, Duration) {
        exercise_with_policy(scenario, false)
    }

    fn exercise_with_policy(
        scenario: Scenario,
        checked: bool,
    ) -> (Result<()>, Vec<String>, Duration) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let address = format!(
            "inproc://bounded-recovery-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&address).unwrap();
        let control = server.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = calls.clone();
        let project_directory = tempfile::tempdir().unwrap();
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "test".into(),
                path: project_directory.path().to_string_lossy().into_owned(),
            }),
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    "test.kicad_pcb".into(),
                ),
            ),
        };
        let target = document.clone();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let pause = |delay| {
                let _ = released.recv_timeout(delay);
            };
            let mut mutated = false;
            let mut dropped = false;
            while let Ok(request) = server.recv() {
                let request = kiapi::common::ApiRequest::decode(request.as_slice()).unwrap();
                let message = request.message.unwrap();
                let name = message.type_url.rsplit('.').next().unwrap().to_string();
                observed.lock().unwrap().push(name.clone());
                let mut response = kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsOk as i32,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                match name.as_str() {
                    "GetOpenDocuments" => {
                        let mut doc = target.clone();
                        if mutated && matches!(scenario, Scenario::TargetChanged) {
                            doc.identifier = Some(
                                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                    "other.kicad_pcb".into(),
                                ),
                            );
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::GetOpenDocumentsResponse {
                                documents: vec![doc],
                            },
                            "kiapi.common.commands.GetOpenDocumentsResponse",
                        ));
                    }
                    "SaveDocumentToString" => {
                        let command = kiapi::common::commands::SaveDocumentToString::decode(
                            message.value.as_slice(),
                        )
                        .unwrap();
                        assert_eq!(command.document, Some(target.clone()));
                        let fixture = include_str!(
                            "../../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb"
                        );
                        let contents =
                            if mutated && (!dropped || matches!(scenario, Scenario::Changed)) {
                                format!("{fixture}\n; changed")
                            } else {
                                fixture.into()
                            };
                        if mutated && matches!(scenario, Scenario::ObserveFailed) {
                            response.status = None;
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::SavedDocumentResponse {
                                document: if mutated && matches!(scenario, Scenario::WrongSnapshot)
                                {
                                    None
                                } else {
                                    Some(target.clone())
                                },
                                contents,
                            },
                            "kiapi.common.commands.SavedDocumentResponse",
                        ));
                    }
                    "BeginCommit" => {
                        if matches!(scenario, Scenario::BeginLate) {
                            pause(LATE);
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::BeginCommitResponse {
                                id: Some(kiapi::common::types::Kiid {
                                    value: "known-commit".into(),
                                }),
                            },
                            "kiapi.common.commands.BeginCommitResponse",
                        ))
                    }
                    "Ping" => {
                        mutated = true;
                        pause(match scenario {
                            Scenario::Success | Scenario::PublishLate => Duration::ZERO,
                            // Past the whole window, but awake again while a
                            // client that wrongly sent EndCommit still waits.
                            Scenario::Exhausted => RECEIVE_TIMEOUT + BUDGET + LATE,
                            _ => LATE,
                        });
                        if matches!(scenario, Scenario::Malformed) {
                            response.status = None;
                        }
                    }
                    "EndCommit" => {
                        let command =
                            kiapi::common::commands::EndCommit::decode(message.value.as_slice())
                                .unwrap();
                        assert_eq!(command.id.unwrap().value, "known-commit");
                        observed
                            .lock()
                            .unwrap()
                            .push(format!("action:{}", command.action));
                        if matches!(scenario, Scenario::PublishLate) {
                            pause(LATE);
                        }
                        if matches!(scenario, Scenario::CleanupSlow) {
                            pause(HUNG);
                        }
                        if matches!(scenario, Scenario::DropFailed) {
                            response.status.as_mut().unwrap().status =
                                kiapi::common::ApiStatusCode::AsBadRequest as i32;
                        } else if command.action
                            == kiapi::common::commands::CommitAction::CmaDrop as i32
                        {
                            dropped = true;
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::EndCommitResponse {},
                            if matches!(scenario, Scenario::DropWrongReplyType) {
                                "kiapi.common.commands.BeginCommitResponse"
                            } else {
                                "kiapi.common.commands.EndCommitResponse"
                            },
                        ));
                    }
                    other => panic!("unexpected {other}"),
                }
                if server.send(response.encode_to_vec().as_slice()).is_err() {
                    break;
                }
            }
        });
        let started = Instant::now();
        let result = KiCadIpcClient::new(address).run_commit_recovering_with_limits(
            document,
            "test",
            |client| {
                client.send_command(
                    &kiapi::common::commands::Ping {},
                    "kiapi.common.commands.Ping",
                )?;
                Ok(())
            },
            RECEIVE_TIMEOUT,
            BUDGET,
            checked,
        );
        let elapsed = started.elapsed();
        drop(release);
        control.close();
        worker.join().unwrap();
        let calls = calls.lock().unwrap().clone();
        (result, calls, elapsed)
    }

    #[test]
    fn bounded_recovery_success_and_late_abort() {
        let (result, calls, _) = exercise(Scenario::Success);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(calls.iter().filter(|s| s.starts_with("action:")).count(), 1);
        assert!(calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaCommit as i32
        )));
        let (result, calls, _) = exercise(Scenario::Late);
        let failure = IpcFailure::from_error(result.unwrap_err());
        assert!(
            matches!(failure, IpcFailure::Recovered(_)),
            "{failure:?}; {calls:?}"
        );
        assert_eq!(calls.iter().filter(|s| *s == "Ping").count(), 1);
        assert!(calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaDrop as i32
        )));
        assert!(!calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaCommit as i32
        )));
        assert_eq!(
            calls
                .iter()
                .filter(|s| *s == "SaveDocumentToString")
                .count(),
            2
        );
    }

    #[test]
    fn checked_recovery_needs_a_typed_drop_reply_and_an_exact_restored_snapshot() {
        for (scenario, recovered, snapshots) in [
            (Scenario::Late, true, 2),
            (Scenario::DropWrongReplyType, false, 1),
        ] {
            let (result, calls, _) = exercise_with_policy(scenario, true);
            let failure = IpcFailure::from_error(result.unwrap_err());
            if recovered {
                assert!(matches!(failure, IpcFailure::Recovered(_)), "{failure:?}");
            } else {
                assert!(matches!(failure, IpcFailure::Uncertain(_)), "{failure:?}");
            }
            assert_eq!(calls.iter().filter(|s| *s == "Ping").count(), 1);
            let actions = calls
                .iter()
                .filter(|s| s.starts_with("action:"))
                .collect::<Vec<_>>();
            assert_eq!(
                actions,
                [&format!(
                    "action:{}",
                    kiapi::common::commands::CommitAction::CmaDrop as i32
                )]
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|s| *s == "SaveDocumentToString")
                    .count(),
                snapshots
            );
        }
    }

    #[test]
    fn bounded_recovery_never_claims_unproven_rollback() {
        let scenarios = [
            Scenario::Exhausted,
            Scenario::DropFailed,
            Scenario::Changed,
            Scenario::TargetChanged,
            Scenario::Malformed,
            Scenario::PublishLate,
            Scenario::CleanupSlow,
            Scenario::WrongSnapshot,
            Scenario::ObserveFailed,
            Scenario::BeginLate,
        ];
        // Each scenario takes seconds, so they run side by side.
        let outcomes = std::thread::scope(|scope| {
            scenarios
                .map(|scenario| {
                    std::thread::Builder::new()
                        .name(format!("{scenario:?}"))
                        .spawn_scoped(scope, move || (scenario, exercise(scenario)))
                        .unwrap()
                })
                .map(|handle| handle.join().unwrap())
        });
        for (scenario, (result, calls, elapsed)) in outcomes {
            let failure = IpcFailure::from_error(result.unwrap_err());
            assert!(
                matches!(failure, IpcFailure::Uncertain(_)),
                "{scenario:?}: {failure:?}"
            );
            // A second of slack for a stalled runner; a client that waits past
            // the shared deadline, or for a HUNG reply, takes longer.
            assert!(
                elapsed < RECEIVE_TIMEOUT + BUDGET + Duration::from_secs(1),
                "{scenario:?}: shared budget exceeded: {elapsed:?}"
            );
            if matches!(scenario, Scenario::Exhausted | Scenario::CleanupSlow) {
                assert!(
                    elapsed >= BUDGET,
                    "{scenario:?}: gave up before the budget: {elapsed:?}"
                );
            }
            if matches!(
                scenario,
                Scenario::Exhausted
                    | Scenario::TargetChanged
                    | Scenario::Malformed
                    | Scenario::BeginLate
            ) {
                assert!(!calls.iter().any(|s| s == "EndCommit"));
            }
            if matches!(scenario, Scenario::PublishLate) {
                assert!(!calls.contains(&format!(
                    "action:{}",
                    kiapi::common::commands::CommitAction::CmaDrop as i32
                )));
            }
        }
    }

    /// The proxy forwards an actual mutation to KiCad, then withholds ONLY
    /// that reply. The rollback must restore actual serialized live state.
    #[test]
    #[ignore = "requires COPPERPOUR_LIVE_RECOVERY_BOARD (disposable open PCB) and enabled KiCad API"]
    fn bounded_recovery_live_delayed_create_restores_snapshot() {
        let board = PathBuf::from(
            // An empty value counts as unset, as in `copperpour_core::app_dirs::env_var`.
            std::env::var_os("COPPERPOUR_LIVE_RECOVERY_BOARD")
                .filter(|v| !v.is_empty())
                .expect("disposable board path required"),
        );
        let real_address = std::env::var("KICAD_API_SOCKET")
            .ok()
            .or_else(crate::socket::detect_ipc_address)
            .expect("KiCad IPC address required");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let address = format!("inproc://live-recovery-{}", std::process::id());
        server.listen(&address).unwrap();
        let control = server.clone();
        let worker = std::thread::spawn(move || {
            while let Ok(request) = server.recv() {
                let envelope = kiapi::common::ApiRequest::decode(request.as_slice()).unwrap();
                let mutation = envelope
                    .message
                    .as_ref()
                    .is_some_and(|m| m.type_url.ends_with("CreateItems"));
                let upstream = nng::Socket::new(nng::Protocol::Req0).unwrap();
                upstream
                    .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_secs(5)))
                    .unwrap();
                upstream
                    .set_opt::<nng::options::SendTimeout>(Some(Duration::from_secs(5)))
                    .unwrap();
                upstream.dial(&real_address).unwrap();
                upstream.send(request.as_slice()).unwrap();
                let response = upstream.recv().unwrap();
                if mutation {
                    std::thread::sleep(Duration::from_millis(700));
                }
                if server.send(response.as_slice()).is_err() {
                    break;
                }
            }
        });
        let client = KiCadIpcClient::new(address);
        let outcome = (|| -> Result<()> {
            let document = client.find_open_board(&board)?;
            let before = client.save_verified_board_snapshot_in(document.clone())?;
            let track = crate::builders::build_track("", 0, "F.Cu", 0.25, 5.0, 5.0, 6.0, 5.0);
            let result = client.run_commit_recovering_with_limits(
                document.clone(),
                "recovery regression",
                |client| {
                    client.create_items_in(
                        document.clone(),
                        vec![pack_any(&track, "kiapi.board.types.Track")],
                    )?;
                    Ok(())
                },
                Duration::from_millis(500),
                Duration::from_secs(5),
                true,
            );
            let error = match result {
                Err(error) => error,
                Ok(()) => anyhow::bail!("the proxy's late response did not abort the batch"),
            };
            anyhow::ensure!(
                error.downcast_ref::<IpcBatchRecovered>().is_some(),
                "{error:#}"
            );
            anyhow::ensure!(
                client.save_verified_board_snapshot_in(document)? == before,
                "live board was not restored"
            );
            Ok(())
        })();
        control.close();
        worker.join().unwrap();
        outcome.unwrap();
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn receive_timeout_is_typed_unknown_not_unreachable() {
        use nng::options::Options;
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let address = format!("inproc://timeout-marker-{}", std::process::id());
        socket.listen(&address).unwrap();
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        // The timeout only bounds the join; a request that arrives after it
        // (a loaded runner) is unanswered either way, which is what's tested.
        let worker = std::thread::spawn(move || {
            let _request = socket.recv();
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
        let error = KiCadIpcClient::new(address)
            .send_command_within(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
                std::time::Duration::from_millis(20),
            )
            .unwrap_err();
        assert!(error.downcast_ref::<IpcOutcomeUnknown>().is_some());
        assert!(!is_transport_unreachable(&error));
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
        worker.join().unwrap();
    }

    #[test]
    fn dial_failure_does_not_expose_endpoint_secrets() {
        let endpoint = "tcp://user:secret@127.0.0.1:1?token=hidden#detail";
        let client = KiCadIpcClient::new(endpoint);
        let error = client
            .send_command(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
            )
            .expect_err("the deliberately unusable endpoint must not answer");
        let diagnostic = format!("{error:#}");

        assert!(diagnostic.contains("[redacted]"), "{diagnostic}");
        assert!(!diagnostic.contains("secret"), "{diagnostic}");
        assert!(!diagnostic.contains("hidden"), "{diagnostic}");
    }

    #[cfg(unix)]
    #[test]
    fn no_listener_probe_keeps_a_silent_listener_distinct_from_a_stale_socket() {
        use std::os::unix::net::UnixListener;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let client = KiCadIpcClient::new(path.to_str().unwrap());
        // A process that accepts connections but never negotiates NNG is
        // ambiguous. The same socket pathname after it closes is stale.
        assert!(!client.no_listener_within(Duration::from_millis(100)));
        drop(listener);
        assert!(path.exists());
        assert!(client.no_listener_within(Duration::from_secs(2)));
    }

    #[test]
    fn each_dial_error_maps_to_the_reason_whose_fix_applies() {
        use UnreachableReason::*;
        let cases = [
            (nng::Error::ConnectionRefused, NoListener),
            (nng::Error::EntryNotFound, NoListener),
            (nng::Error::PermissionDenied, AccessDenied),
            (nng::Error::TimedOut, HandshakeFailed),
            (nng::Error::Closed, HandshakeFailed),
            (nng::Error::ConnectionShutdown, HandshakeFailed),
            (nng::Error::ConnectionReset, HandshakeFailed),
            (nng::Error::ConnectionAborted, HandshakeFailed),
            (nng::Error::Protocol, HandshakeFailed),
            (nng::Error::AddressInvalid, TransportError),
            (nng::Error::OutOfMemory, TransportError),
        ];
        for (error, expected) in cases {
            assert_eq!(
                UnreachableReason::from_dial_error(error),
                expected,
                "{error:?}"
            );
        }
    }

    /// NNG's POSIX errno table has no `ENOTCONN`, so a peer that closes before
    /// negotiation can surface as a raw errno on macOS (#711). Only that errno
    /// joins `HandshakeFailed`; any other raw errno stays a transport error.
    #[cfg(unix)]
    #[test]
    fn a_raw_enotconn_dial_error_is_a_failed_handshake() {
        use UnreachableReason::*;
        let cases = [
            (
                nng::Error::SystemErr(libc::ENOTCONN as u32),
                HandshakeFailed,
            ),
            (nng::Error::SystemErr(libc::EIO as u32), TransportError),
        ];
        for (error, expected) in cases {
            assert_eq!(
                UnreachableReason::from_dial_error(error),
                expected,
                "{error:?}"
            );
        }
    }

    #[test]
    fn every_reason_has_a_distinct_name_and_its_own_explanation() {
        use UnreachableReason::*;
        let all = [
            NotConfigured,
            NoListener,
            AccessDenied,
            HandshakeFailed,
            TransportError,
        ];
        let names: std::collections::HashSet<_> = all.iter().map(|r| r.as_str()).collect();
        let explanations: std::collections::HashSet<_> =
            all.iter().map(|r| r.explanation()).collect();
        assert_eq!(names.len(), all.len());
        assert_eq!(explanations.len(), all.len());
        assert!(AccessDenied
            .explanation()
            .contains("same operating-system user"));
    }

    /// An ambiguous client refuses as not configured, names every
    /// candidate, and dials none of them: the addresses below do not exist,
    /// so a dial would report `no_listener` instead.
    #[test]
    fn an_ambiguous_client_names_the_candidates_and_dials_none() {
        let client = KiCadIpcClient::ambiguous(vec![
            "ipc:///nonexistent/kicad/api.sock".into(),
            "ipc:///nonexistent/kicad/api-42.sock".into(),
        ]);
        let outcome = client.ping_outcome();
        assert_eq!(
            outcome.failure_kind(),
            Some("not_configured"),
            "{outcome:?}"
        );
        let error = client.get_open_documents().unwrap_err();
        assert!(is_transport_unreachable(&error));
        let message = format!("{error:#}");
        assert!(message.contains("api.sock"), "{message}");
        assert!(message.contains("api-42.sock"), "{message}");
        assert!(message.contains("none was picked"), "{message}");
    }

    #[test]
    fn an_unconfigured_client_reports_not_configured() {
        let mut client = KiCadIpcClient::new("");
        client.socket_path.clear();
        let outcome = client.ping_outcome();
        assert!(!outcome.is_responsive());
        assert_eq!(
            outcome.failure_kind(),
            Some("not_configured"),
            "{outcome:?}"
        );
        assert!(!client.ping().unwrap());
    }

    #[test]
    fn the_reason_is_read_from_the_marker_never_from_the_text() {
        let lookalike =
            anyhow::anyhow!("Cannot connect to KiCad IPC at ipc://x: Permission denied");
        assert_eq!(unreachable_reason(&lookalike), None);

        let marked = unreachable_error(UnreachableReason::AccessDenied, "refused")
            .context("outer context")
            .context("outermost context");
        assert_eq!(
            unreachable_reason(&marked),
            Some(UnreachableReason::AccessDenied)
        );
        assert!(is_transport_unreachable(&marked));
    }

    #[test]
    fn a_marker_built_the_old_way_still_classifies_as_unreachable() {
        // `TransportUnreachable` stays a constructible unit struct (#535
        // review): code that builds one without a reason must still compile
        // and still be treated as unreachable, just unclassified.
        let bare = anyhow::Error::new(TransportUnreachable).context("caller context");
        assert!(is_transport_unreachable(&bare));
        assert!(matches!(
            IpcFailure::from_error(anyhow::Error::new(TransportUnreachable)),
            IpcFailure::Unreachable { .. }
        ));
        assert_eq!(
            unreachable_reason(&bare),
            Some(UnreachableReason::TransportError)
        );
    }

    #[test]
    fn a_classified_failure_renders_its_chain_as_a_string_context_did() {
        let error = unreachable_error(UnreachableReason::NoListener, "Cannot connect to KiCad");
        assert_eq!(error.to_string(), "Cannot connect to KiCad");
        assert_eq!(
            format!("{error:#}"),
            "Cannot connect to KiCad: KiCad IPC transport unreachable"
        );
    }
}

#[cfg(test)]
mod document_path_tests {
    use super::*;

    /// An absolute project directory on the platform running the test.
    ///
    /// `Path::is_absolute` is what decides whether a project directory can
    /// place a bare board filename, and a POSIX-rooted path is *not* absolute
    /// on Windows — it is relative to the current drive. Keeping the rule
    /// strict is deliberate; the fixture has to speak the local dialect.
    fn project_dir() -> &'static str {
        if cfg!(windows) {
            r"C:\work\controller"
        } else {
            "/work/controller"
        }
    }

    fn expected_board() -> PathBuf {
        PathBuf::from(project_dir()).join("controller.kicad_pcb")
    }

    fn board_document(
        filename: &str,
        project_path: Option<&str>,
    ) -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    filename.to_string(),
                ),
            ),
            project: project_path.map(|path| kiapi::common::types::ProjectSpecifier {
                name: "controller".to_string(),
                path: path.to_string(),
            }),
        }
    }

    /// KiCad's documented form: a bare filename plus the project directory.
    #[test]
    fn relative_board_filename_is_resolved_against_project_path() {
        assert_eq!(
            board_document_path(&board_document("controller.kicad_pcb", Some(project_dir())))
                .unwrap(),
            expected_board()
        );
        assert_eq!(
            board_document_identity(&board_document("controller.kicad_pcb", Some(project_dir())))
                .unwrap(),
            expected_board()
        );
    }

    /// The record that used to be dropped. A bare filename with no project
    /// directory names no file on disk, and the old lookup skipped it and then
    /// reported the requested board absent — which is what let a file write
    /// proceed past evidence nobody had read.
    #[test]
    fn a_bare_filename_with_no_project_directory_is_not_an_identity() {
        let reason = board_document_identity(&board_document("controller.kicad_pcb", None))
            .expect_err("a bare filename places no file on disk");

        assert!(reason.contains("controller.kicad_pcb"), "{reason}");
        assert!(reason.contains("no project directory"), "{reason}");
    }

    #[test]
    fn a_relative_project_path_is_not_an_identity() {
        assert!(board_document_identity(&board_document(
            "controller.kicad_pcb",
            Some("controller")
        ))
        .is_err());
    }

    #[test]
    fn an_empty_board_filename_is_not_an_identity() {
        assert!(board_document_identity(&board_document("", Some(project_dir()))).is_err());
        assert!(board_document_identity(&board_document("   ", Some(project_dir()))).is_err());
    }

    #[test]
    fn a_document_with_no_identifier_is_not_an_identity() {
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: None,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "controller".to_string(),
                path: project_dir().to_string(),
            }),
        };

        assert!(board_document_identity(&document)
            .expect_err("no identifier")
            .contains("no identifier"));
    }

    /// A PCB document identified as something other than a board filename is
    /// a shape Copperpour does not model. It is not a board that is absent.
    #[test]
    fn a_non_board_identifier_is_not_an_identity() {
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::SheetPath(
                    kiapi::common::types::SheetPath {
                        path: vec![],
                        path_human_readable: "/".to_string(),
                    },
                ),
            ),
            project: None,
        };

        assert!(board_document_identity(&document).is_err());
    }

    /// A board deleted out from under an open editor still has to compare
    /// equal to itself — `canonicalize` cannot resolve it, so the identity is
    /// normalized lexically instead.
    #[test]
    fn a_missing_path_is_still_comparable_to_itself() {
        assert_eq!(
            comparable_identity(&PathBuf::from(project_dir()).join("./gone.kicad_pcb")).unwrap(),
            comparable_identity(&PathBuf::from(project_dir()).join("sub/../gone.kicad_pcb"))
                .unwrap()
        );
        assert_ne!(
            comparable_identity(&PathBuf::from(project_dir()).join("gone.kicad_pcb")).unwrap(),
            comparable_identity(&PathBuf::from(project_dir()).join("other.kicad_pcb")).unwrap()
        );
    }

    /// Two paths through a symlink are one board. `canonicalize` is what makes
    /// them compare equal, and losing it would turn a board KiCad *has* open
    /// into one it does not.
    #[test]
    fn a_symlinked_path_resolves_to_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.kicad_pcb");
        std::fs::write(&real, "(kicad_pcb)").unwrap();
        let link = dir.path().join("link.kicad_pcb");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(&real, &link).unwrap();

        #[cfg(unix)]
        assert_eq!(
            comparable_identity(&real).unwrap(),
            comparable_identity(&link).unwrap()
        );
    }

    /// Every message that names an open board names it as a user can paste
    /// it back. On Windows `canonicalize` returns `\\?\C:\…`, which this
    /// rejects (#673); the match itself still runs on the resolved form.
    #[test]
    fn open_boards_are_named_without_the_verbatim_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open.kicad_pcb");
        std::fs::write(&open, "(kicad_pcb)").unwrap();
        let requested = dir.path().join("requested.kicad_pcb");
        let document = board_document(open.to_str().unwrap(), None);
        let resolved = open.canonicalize().unwrap();
        let assert_pasteable = |shown: &str| {
            assert!(!shown.starts_with(r"\\?\"), "{shown}");
            assert_eq!(Path::new(shown).canonicalize().unwrap(), resolved);
        };

        let Err(BoardTargetError::WrongDocument { open_documents, .. }) =
            select_requested_board(std::slice::from_ref(&document), &requested)
        else {
            panic!("a different open board is the wrong document");
        };
        assert_eq!(open_documents.len(), 1);
        assert_pasteable(&open_documents[0]);

        let twice = [document.clone(), document.clone()];
        let Err(BoardTargetError::AmbiguousDocument { candidates, .. }) =
            select_requested_board(&twice, &open)
        else {
            panic!("one board open twice is ambiguous");
        };
        assert_eq!(candidates.len(), 2);
        candidates.iter().for_each(|shown| assert_pasteable(shown));

        let Err(BoardTargetError::UnresolvedDocumentIdentities { reasons, .. }) =
            select_requested_board(&twice, &requested)
        else {
            panic!("a board open twice is not a list absence can be read from");
        };
        let [reason] = reasons.as_slice() else {
            panic!("{reasons:?}");
        };
        assert!(!reason.contains(r"\\?\"), "{reason}");
        assert!(reason.contains(&display_path(&resolved)), "{reason}");
    }

    #[test]
    fn first_duplicate_finds_a_repeated_identity() {
        let a = PathBuf::from(project_dir()).join("a.kicad_pcb");
        let b = PathBuf::from(project_dir()).join("b.kicad_pcb");

        assert_eq!(first_duplicate(&[&a, &b]), None);
        assert_eq!(first_duplicate(&[&a, &b, &a]), Some(&a));
    }
}
#[cfg(test)]
mod footprint_graphics_tests {
    use super::*;
    use prost::Message;

    fn build(
        graphics: &[IpcGraphicDefinition],
        x: f64,
        y: f64,
        rotation: f64,
    ) -> kiapi::board::types::FootprintInstance {
        let any = KiCadIpcClient::build_footprint_item(
            "Lib:Fp",
            "R1",
            "R",
            &[],
            graphics,
            &crate::types::IpcFieldPlacement::default(),
            x,
            y,
            rotation,
            "F.Cu",
        )
        .unwrap();
        kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap()
    }

    fn shapes(
        fp: &kiapi::board::types::FootprintInstance,
    ) -> Vec<kiapi::board::types::BoardGraphicShape> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|any| any.type_url.ends_with("BoardGraphicShape"))
            .map(|any| {
                kiapi::board::types::BoardGraphicShape::decode(any.value.as_slice()).unwrap()
            })
            .collect()
    }

    fn texts(fp: &kiapi::board::types::FootprintInstance) -> Vec<kiapi::board::types::BoardText> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|any| any.type_url.ends_with("BoardText"))
            .map(|any| kiapi::board::types::BoardText::decode(any.value.as_slice()).unwrap())
            .collect()
    }

    /// Courtyard rect + silk line + fab text at rotation 90 must come out on
    /// their own layers, at absolute board coordinates rotated with the part.
    ///
    /// transform_pad at 90°: (lx, ly) → (x + ly, y − lx).
    #[test]
    fn rotation_90_pretransforms_graphics_to_absolute_board_space() {
        let graphics = vec![
            IpcGraphicDefinition::Rect {
                start: (-1.0, -2.0),
                end: (1.0, 2.0),
                layer: "F.CrtYd".to_string(),
                width: 0.05,
                line_style: crate::IpcLineStyle::Solid,
                filled: false,
            },
            IpcGraphicDefinition::Line {
                start: (-1.0, 0.0),
                end: (1.0, 0.0),
                layer: "F.SilkS".to_string(),
                width: 0.12,
                line_style: crate::IpcLineStyle::Solid,
            },
            IpcGraphicDefinition::Text {
                text: "hello".to_string(),
                position: (0.0, 2.0),
                rotation: 0.0,
                layer: "F.Fab".to_string(),
                size: 0.5,
                stroke_width_mm: 0.075,
                keep_upright: true,
                style: Default::default(),
            },
        ];
        let fp = build(&graphics, 100.0, 50.0, 90.0);

        let shapes = shapes(&fp);
        assert_eq!(shapes.len(), 2);

        // The rectangle stays axis-aligned at a cardinal rotation: corners
        // (-1,-2) → (98, 51) and (1,2) → (102, 49), kept in that order as
        // KiCad keeps them.
        let rect = &shapes[0];
        assert_eq!(rect.layer, kiapi::board::types::BoardLayer::BlFCrtYd as i32);
        let geometry = rect.shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Rectangle(r) = geometry else {
            panic!("expected Rectangle geometry, got {geometry:?}");
        };
        assert_eq!(r.top_left.unwrap().x_nm, 98_000_000);
        assert_eq!(r.top_left.unwrap().y_nm, 51_000_000);
        assert_eq!(r.bottom_right.unwrap().x_nm, 102_000_000);
        assert_eq!(r.bottom_right.unwrap().y_nm, 49_000_000);

        // Silk line (-1,0)→(1,0) rotates to (100,51)→(100,49).
        let line = &shapes[1];
        assert_eq!(line.layer, kiapi::board::types::BoardLayer::BlFSilkS as i32);
        let geometry = line.shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Segment(s) = geometry else {
            panic!("expected Segment geometry, got {geometry:?}");
        };
        assert_eq!(s.start.unwrap().x_nm, 100_000_000);
        assert_eq!(s.start.unwrap().y_nm, 51_000_000);
        assert_eq!(s.end.unwrap().x_nm, 100_000_000);
        assert_eq!(s.end.unwrap().y_nm, 49_000_000);

        // Fab text at local (0,2) lands at (102, 50) with its angle rotated.
        let texts = texts(&fp);
        assert_eq!(texts.len(), 1);
        let text = texts[0].text.as_ref().unwrap();
        assert_eq!(
            texts[0].layer,
            kiapi::board::types::BoardLayer::BlFFab as i32
        );
        assert_eq!(text.position.unwrap().x_nm, 102_000_000);
        assert_eq!(text.position.unwrap().y_nm, 50_000_000);
        assert_eq!(
            text.attributes
                .as_ref()
                .unwrap()
                .angle
                .unwrap()
                .value_degrees,
            90.0
        );
    }

    /// KiCad saves each footprint shape with the line style it is given and an
    /// unknown one as `default`, so the library's style must reach the shape.
    /// Text keeps its upright flag, and is multiline as KiCad loads it.
    #[test]
    fn graphics_carry_their_line_style_and_text_its_upright_flag() {
        use kiapi::common::types::StrokeLineStyle;
        let line = |line_style| IpcGraphicDefinition::Line {
            start: (0.0, 0.0),
            end: (1.0, 0.0),
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style,
        };
        let text = |keep_upright| IpcGraphicDefinition::Text {
            text: "hello".to_string(),
            position: (0.0, 0.0),
            rotation: 0.0,
            layer: "F.Fab".to_string(),
            size: 0.5,
            stroke_width_mm: 0.075,
            keep_upright,
            style: Default::default(),
        };
        let graphics = vec![
            line(crate::IpcLineStyle::Default),
            line(crate::IpcLineStyle::Solid),
            line(crate::IpcLineStyle::Dash),
            IpcGraphicDefinition::Rect {
                start: (-1.0, -1.0),
                end: (1.0, 1.0),
                layer: "F.CrtYd".to_string(),
                width: 0.05,
                line_style: crate::IpcLineStyle::DashDotDot,
                filled: false,
            },
            text(true),
            text(false),
        ];
        let fp = build(&graphics, 0.0, 0.0, 0.0);
        let styles: Vec<_> = shapes(&fp)
            .iter()
            .map(|shape| {
                let stroke = shape.shape.as_ref().unwrap().attributes.as_ref().unwrap();
                stroke.stroke.as_ref().unwrap().style()
            })
            .collect();
        assert_eq!(
            styles,
            [
                StrokeLineStyle::SlsDefault,
                StrokeLineStyle::SlsSolid,
                StrokeLineStyle::SlsDash,
                StrokeLineStyle::SlsDashdotdot,
            ]
        );
        let flags: Vec<_> = texts(&fp)
            .iter()
            .map(|text| {
                let attributes = text.text.as_ref().unwrap().attributes.as_ref().unwrap();
                (attributes.keep_upright, attributes.multiline)
            })
            .collect();
        assert_eq!(flags, [(true, true), (false, true)]);
    }

    /// #949: a library polygon whose last point repeats its first reaches
    /// KiCad open with that point, placed and turned, so KiCad keeps it, as
    /// placement, the refresh and the sync's replace all build it here.
    #[test]
    fn a_polygon_repeating_its_first_point_is_sent_open_with_every_point() {
        use kiapi::common::types::graphic_shape::Geometry;
        let poly = |points: Vec<(f64, f64)>| IpcGraphicDefinition::Poly {
            points,
            layer: "B.SilkS".to_string(),
            width: 0.12,
            line_style: crate::IpcLineStyle::Solid,
            filled: true,
        };
        let graphics = vec![
            poly(vec![
                (-3.18, 7.52),
                (-3.18, 8.0),
                (-3.66, 7.52),
                (-3.18, 7.52),
            ]),
            poly(vec![(-3.18, 7.52), (-3.18, 8.0), (-3.66, 7.52)]),
        ];
        let fp = build(&graphics, 100.0, 50.0, 30.0);
        let outlines: Vec<_> = shapes(&fp)
            .iter()
            .map(
                |shape| match shape.shape.as_ref().unwrap().geometry.as_ref().unwrap() {
                    Geometry::Polygon(set) => set.polygons[0].outline.clone().unwrap(),
                    other => panic!("expected a polygon, got {other:?}"),
                },
            )
            .collect();
        assert_eq!(outlines.len(), 2);
        assert!(!outlines[0].closed);
        assert_eq!(outlines[0].nodes.len(), 4);
        assert_eq!(outlines[0].nodes.first(), outlines[0].nodes.last());
        assert!(outlines[1].closed);
        assert_eq!(outlines[1].nodes.len(), 3);
    }

    /// KiCad keeps a footprint text's angle as placed, 180° here, and turns
    /// keep-upright text for reading on its own; flipping it here would turn
    /// `(unlocked yes)` text upside down.
    #[test]
    fn text_angles_turn_with_the_footprint() {
        let graphics = vec![IpcGraphicDefinition::Text {
            text: "hello".to_string(),
            position: (0.0, 0.0),
            rotation: 0.0,
            layer: "F.Fab".to_string(),
            size: 0.5,
            stroke_width_mm: 0.075,
            keep_upright: true,
            style: Default::default(),
        }];
        let fp = build(&graphics, 0.0, 0.0, 180.0);
        let texts = texts(&fp);
        assert_eq!(
            texts[0]
                .text
                .as_ref()
                .unwrap()
                .attributes
                .as_ref()
                .unwrap()
                .angle
                .unwrap()
                .value_degrees,
            180.0
        );
    }

    /// The Rectangle protobuf message is axis-aligned by construction, so a
    /// non-cardinal rotation must degrade the rect to its four rotated corners
    /// as a polygon — mirroring EDA_SHAPE::Rotate.
    #[test]
    fn non_cardinal_rotation_emits_rect_as_polygon() {
        let graphics = vec![IpcGraphicDefinition::Rect {
            start: (-1.0, -1.0),
            end: (1.0, 1.0),
            layer: "F.CrtYd".to_string(),
            width: 0.05,
            line_style: crate::IpcLineStyle::Solid,
            filled: false,
        }];
        let fp = build(&graphics, 0.0, 0.0, 45.0);
        let shapes = shapes(&fp);
        assert_eq!(shapes.len(), 1);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Polygon(poly) = geometry else {
            panic!("expected Polygon geometry for a 45-degree rect, got {geometry:?}");
        };
        let outline = poly.polygons[0].outline.as_ref().unwrap();
        assert!(outline.closed);
        assert_eq!(outline.nodes.len(), 4);
        // Corner (-1,-1) at 45°: bx = -cos45 - sin45 = -√2, by = sin45 - cos45 = 0.
        let first = match outline.nodes[0].geometry.as_ref().unwrap() {
            kiapi::common::types::poly_line_node::Geometry::Point(p) => p,
            other => panic!("expected Point node, got {other:?}"),
        };
        let sqrt2_nm = (std::f64::consts::SQRT_2 * 1_000_000.0) as i64;
        assert!((first.x_nm + sqrt2_nm).abs() < 10, "x={}", first.x_nm);
        assert!(first.y_nm.abs() < 10, "y={}", first.y_nm);
    }

    /// A circle's circumference point turns with the footprint, as KiCad
    /// turns it, so the radius and the point's direction both survive.
    #[test]
    fn circle_center_and_circumference_point_rotate_together() {
        let graphics = vec![IpcGraphicDefinition::Circle {
            center: (1.0, 0.0),
            end: (1.5, 0.0),
            layer: "F.Fab".to_string(),
            width: 0.1,
            line_style: crate::IpcLineStyle::Solid,
            filled: true,
        }];
        let fp = build(&graphics, 10.0, 10.0, 90.0);
        let shapes = shapes(&fp);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Circle(c) = geometry else {
            panic!("expected Circle geometry, got {geometry:?}");
        };
        // Center (1,0) at 90° around (10,10): (10, 9).
        assert_eq!(c.center.unwrap().x_nm, 10_000_000);
        assert_eq!(c.center.unwrap().y_nm, 9_000_000);
        // The point (1.5,0) turns the same way: (10, 8.5), still 0.5 mm out.
        assert_eq!(c.radius_point.unwrap().x_nm, 10_000_000);
        assert_eq!(c.radius_point.unwrap().y_nm, 8_500_000);
    }

    /// A library circle whose circumference point is not to the right of its
    /// centre keeps that point, as KiCad does: TestPoint_THTPad's silkscreen
    /// circle is `(center 0 0) (end 0 1.2)`.
    #[test]
    fn a_circle_keeps_its_library_circumference_point() {
        let graphics = vec![IpcGraphicDefinition::Circle {
            center: (0.0, 0.0),
            end: (0.0, 1.2),
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style: crate::IpcLineStyle::Solid,
            filled: false,
        }];
        let fp = build(&graphics, 122.3, 65.2, 0.0);
        let shapes = shapes(&fp);
        let geometry = shapes[0].shape.as_ref().unwrap().geometry.as_ref().unwrap();
        let kiapi::common::types::graphic_shape::Geometry::Circle(c) = geometry else {
            panic!("expected Circle geometry, got {geometry:?}");
        };
        assert_eq!(c.center.unwrap().x_nm, 122_300_000);
        assert_eq!(c.center.unwrap().y_nm, 65_200_000);
        assert_eq!(c.radius_point.unwrap().x_nm, 122_300_000);
        assert_eq!(c.radius_point.unwrap().y_nm, 66_400_000);
    }

    /// #117 guard for the pad path: the same PST_NORMAL rule that broke
    /// `add_via` applies to every pad we build, including the back-side case
    /// that B.Cu placement (#115) will eventually exercise.
    #[test]
    fn pad_stacks_are_unpackable_on_both_sides() {
        use crate::builders::tests::assert_normal_padstack_is_unpackable;

        let pad = |layer: &str| IpcPadDefinition {
            number: "1".to_string(),
            pad_type: "smd".to_string(),
            shape: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            size_x: 1.0,
            size_y: 1.0,
            layers: vec![layer.to_string()],
            drill_x: None,
            drill_y: None,
            drill_oval: false,
            roundrect_ratio: 0.0,
            metadata: Default::default(),
            custom: None,
            rotation: 0.0,
        };

        for layer in ["F.Cu", "B.Cu"] {
            let any = KiCadIpcClient::build_footprint_item(
                "Lib:Fp",
                "R1",
                "R",
                &[pad(layer)],
                &[],
                &crate::types::IpcFieldPlacement::default(),
                10.0,
                10.0,
                0.0,
                "F.Cu",
            )
            .unwrap();
            let fp = kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap();
            let pad_any = fp
                .definition
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find(|any| any.type_url.ends_with("types.Pad"))
                .expect("pad item");
            let decoded = kiapi::board::types::Pad::decode(pad_any.value.as_slice()).unwrap();
            assert_normal_padstack_is_unpackable(
                decoded.pad_stack.as_ref().expect("pad_stack"),
                &format!("build_footprint_item pad on {layer}"),
            );
        }
    }

    /// A `Dwgs.User` graphic is ordinary, official-library content and must
    /// place — this is the exact shape that terminated KiCAD 10.0.5 in #237,
    /// via `Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal`
    /// (two such children) and
    /// `Connector:BJB_Pico_46.110.1001_Receptacle_Horizontal` (eight).
    #[test]
    fn user_layer_graphics_reach_kicad_on_their_real_layer() {
        let graphics = vec![
            IpcGraphicDefinition::Line {
                start: (0.0, 0.0),
                end: (1.0, 0.0),
                layer: "Dwgs.User".to_string(),
                width: 0.1,
                line_style: crate::IpcLineStyle::Solid,
            },
            IpcGraphicDefinition::Text {
                text: "PCB Edge".to_string(),
                position: (0.0, 3.1),
                rotation: 0.0,
                layer: "Dwgs.User".to_string(),
                size: 1.0,
                stroke_width_mm: 0.15,
                keep_upright: true,
                style: Default::default(),
            },
        ];
        let any = KiCadIpcClient::build_footprint_item(
            "Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal",
            "J1",
            "USB_C",
            &[],
            &graphics,
            &crate::types::IpcFieldPlacement::default(),
            100.0,
            100.0,
            0.0,
            "F.Cu",
        )
        .expect("a Dwgs.User graphic must place");

        let fp = kiapi::board::types::FootprintInstance::decode(any.value.as_slice()).unwrap();
        let undefined = kiapi::board::types::BoardLayer::BlUndefined as i32;
        let drawings = kiapi::board::types::BoardLayer::BlDwgsUser as i32;
        let mut seen = 0;
        for item in &fp.definition.as_ref().unwrap().items {
            let layer = if item.type_url.ends_with("BoardGraphicShape") {
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                    .unwrap()
                    .layer
            } else if item.type_url.ends_with("BoardText") {
                kiapi::board::types::BoardText::decode(item.value.as_slice())
                    .unwrap()
                    .layer
            } else {
                continue;
            };
            if layer == drawings {
                seen += 1;
            }
            assert_ne!(
                layer, undefined,
                "no child may carry BL_UNDEFINED — KiCAD crashes on it, it does not refuse it"
            );
        }
        assert_eq!(seen, 2, "both Dwgs.User children must survive");
    }

    /// And a layer this build genuinely cannot represent is refused before any
    /// item is constructed, rather than silently downgraded to `BL_UNDEFINED`.
    ///
    /// Widening `layer_from_name` fixed the layers KiCAD 10 has today; this is
    /// what stops the next one KiCAD adds from crashing it again.
    #[test]
    fn an_unmappable_layer_refuses_the_whole_footprint() {
        let build = |pads: &[IpcPadDefinition], graphics: &[IpcGraphicDefinition], layer: &str| {
            KiCadIpcClient::build_footprint_item(
                "Lib:Fp",
                "R1",
                "R",
                pads,
                graphics,
                &crate::types::IpcFieldPlacement::default(),
                0.0,
                0.0,
                0.0,
                layer,
            )
        };

        let graphic = vec![IpcGraphicDefinition::Line {
            start: (0.0, 0.0),
            end: (1.0, 1.0),
            layer: "In99.Cu".to_string(),
            width: 0.1,
            line_style: crate::IpcLineStyle::Solid,
        }];
        let error = format!(
            "{:#}",
            build(&[], &graphic, "F.Cu").expect_err("graphic layer")
        );
        assert!(error.contains("In99.Cu"), "{error}");
        assert!(error.contains("fp_line"), "{error}");

        let pad = vec![IpcPadDefinition {
            number: "1".to_string(),
            pad_type: "smd".to_string(),
            shape: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            size_x: 1.0,
            size_y: 1.0,
            layers: vec!["Nope.Cu".to_string()],
            drill_x: None,
            drill_y: None,
            drill_oval: false,
            roundrect_ratio: 0.0,
            metadata: Default::default(),
            custom: None,
            rotation: 0.0,
        }];
        let error = format!("{:#}", build(&pad, &[], "F.Cu").expect_err("pad layer"));
        assert!(error.contains("Nope.Cu"), "{error}");

        let error = format!(
            "{:#}",
            build(&[], &[], "Middle.Cu").expect_err("root layer")
        );
        assert!(error.contains("Middle.Cu"), "{error}");

        // The wildcards KiCAD itself writes are expanded, not mapped, so they
        // must keep working.
        let through_hole = vec![IpcPadDefinition {
            layers: vec!["*.Cu".to_string(), "*.Mask".to_string()],
            ..pad[0].clone()
        }];
        assert!(build(&through_hole, &[], "F.Cu").is_ok());
    }
}

#[cfg(test)]
mod footprint_graphic_tests {
    use super::*;
    use crate::builders;
    use crate::transform::Xform;

    /// A footprint at (100, 100) rotated `angle` degrees, carrying `items`.
    fn instance(
        angle: f64,
        items: Vec<prost_types::Any>,
    ) -> kiapi::board::types::FootprintInstance {
        kiapi::board::types::FootprintInstance {
            position: Some(builders::vec2(100.0, 100.0)),
            orientation: Some(kiapi::common::types::Angle {
                value_degrees: angle,
            }),
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn frame_reports_anchor_and_orientation() {
        let ((x, y), angle) = footprint_frame(&instance(90.0, vec![]));
        assert_eq!(
            (x, y),
            (builders::mm_to_nm(100.0), builders::mm_to_nm(100.0))
        );
        assert_eq!(angle, 90.0);
    }

    #[test]
    fn frame_defaults_to_the_origin_unrotated() {
        let fp = kiapi::board::types::FootprintInstance::default();
        assert_eq!(footprint_frame(&fp), ((0, 0), 0.0));
    }

    #[test]
    fn geometry_kind_names_each_shape() {
        use kiapi::common::types::graphic_shape::Geometry;
        let poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(0.0, 0.0)]]);
        let seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        let of = |s: &kiapi::board::types::BoardGraphicShape| -> &'static str {
            geometry_kind(s.shape.as_ref().unwrap().geometry.as_ref().unwrap())
        };
        assert_eq!(of(&poly), "polygon");
        assert_eq!(of(&seg), "segment");
        // The remaining names are not decoration: `replace_polygon_outline`
        // interpolates this string into the refusal a caller reads when they
        // aim a vertex list at the wrong graphic. A wrong name there sends
        // someone looking for a shape that isn't the one they picked.
        assert_eq!(
            of(&builders::board_rectangle(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, 1.0, false
            )),
            "rectangle"
        );
        assert_eq!(
            of(&builders::board_circle(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, false
            )),
            "circle"
        );
        assert_eq!(
            of(&builders::board_arc(
                "F.SilkS", 0.1, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0
            )),
            "arc"
        );
        // Exhaustiveness is enforced by the match, not by listing every arm here.
        let _ = |g: &Geometry| geometry_kind(g);
    }

    #[test]
    fn geometry_points_reads_a_polygon_outline_in_order() {
        let poly = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[vec![(13.9, -0.5), (13.9, 0.5), (13.0, 0.0)]],
        );
        let pts = geometry_points(poly.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![
                (builders::mm_to_nm(13.9), builders::mm_to_nm(-0.5)),
                (builders::mm_to_nm(13.9), builders::mm_to_nm(0.5)),
                (builders::mm_to_nm(13.0), builders::mm_to_nm(0.0)),
            ]
        );
    }

    #[test]
    fn geometry_points_reads_a_segment_as_start_then_end() {
        let seg = builders::board_segment("F.SilkS", 0.1, -19.0, 0.0, -17.0, 0.0);
        let pts = geometry_points(seg.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![
                (builders::mm_to_nm(-19.0), builders::mm_to_nm(0.0)),
                (builders::mm_to_nm(-17.0), builders::mm_to_nm(0.0)),
            ]
        );
    }

    /// A vertex KiCad did not populate is dropped, not reported as the origin.
    /// (0, 0) is a plausible-looking coordinate, so substituting it turns a
    /// malformed shape into a well-formed one in the wrong place.
    #[test]
    fn geometry_points_omits_a_missing_vertex() {
        let mut seg = builders::board_segment("F.SilkS", 0.1, -19.0, 0.0, -17.0, 0.0);
        match seg
            .shape
            .as_mut()
            .and_then(|s| s.geometry.as_mut())
            .unwrap()
        {
            kiapi::common::types::graphic_shape::Geometry::Segment(s) => s.end = None,
            other => panic!("expected a segment, got {other:?}"),
        }

        let pts = geometry_points(seg.shape.as_ref().unwrap().geometry.as_ref().unwrap());
        assert_eq!(
            pts,
            vec![(builders::mm_to_nm(-19.0), builders::mm_to_nm(0.0))],
            "the absent end is missing from the list, not reported as (0, 0)"
        );
    }

    /// A polygon carrying a cutout or a second outline must be countable, since
    /// both the read and the write path only handle the first outline.
    #[test]
    fn polygon_extent_counts_outlines_and_holes() {
        let simple = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]],
        );
        let geom = |s: &kiapi::board::types::BoardGraphicShape| {
            s.shape.as_ref().unwrap().geometry.as_ref().unwrap().clone()
        };
        assert_eq!(polygon_extent(&geom(&simple)), (1, 0));

        let two = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[
                vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                vec![(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)],
            ],
        );
        assert_eq!(polygon_extent(&geom(&two)), (2, 0));

        // A hole on the first outline — what board_polygon never builds.
        let mut holed = simple.clone();
        if let kiapi::common::types::graphic_shape::Geometry::Polygon(ps) = holed
            .shape
            .as_mut()
            .and_then(|s| s.geometry.as_mut())
            .unwrap()
        {
            ps.polygons[0].holes.push(kiapi::common::types::PolyLine {
                nodes: vec![],
                closed: true,
            });
        }
        assert_eq!(polygon_extent(&geom(&holed)), (1, 1));

        // Every other kind reports nothing rather than a misleading 1.
        let seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        assert_eq!(polygon_extent(&geom(&seg)), (0, 0));
    }

    /// The arithmetic both new methods stand on: a footprint-local point
    /// pushed into board space and read back must land where it started, at a
    /// rotation where getting the sign wrong is visible.
    #[test]
    fn local_to_board_and_back_round_trips_under_rotation() {
        let fp = instance(90.0, vec![]);
        let (anchor, angle) = footprint_frame(&fp);

        let to_board = Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: angle,
        };
        let to_local = Xform::Rotate {
            cx_nm: anchor.0,
            cy_nm: anchor.1,
            delta_deg: -angle,
        };

        for &(x_mm, y_mm) in &[(13.5, -0.5), (13.5, 0.5), (12.7, 0.0), (-19.0, 3.25)] {
            let (rx, ry) = to_board.point(builders::mm_to_nm(x_mm), builders::mm_to_nm(y_mm));
            let (bx, by) = (anchor.0 + rx, anchor.1 + ry);
            let (lx, ly) = to_local.point(bx, by);
            assert_eq!(
                (
                    builders::nm_to_mm(lx - anchor.0),
                    builders::nm_to_mm(ly - anchor.1)
                ),
                (x_mm, y_mm),
                "round trip lost ({x_mm}, {y_mm})"
            );
        }
    }
    /// #1326: before `UpdateItems`, a footprint holding a closed outline that
    /// repeats its first point is re-encoded with that outline open; any other
    /// item, and a footprint without one, goes out as packed.
    #[test]
    fn only_footprints_with_a_repeated_closing_point_are_re_encoded() {
        let closed_repeat = || {
            let mut shape = builders::board_polygon(
                "F.SilkS",
                0.12,
                true,
                &[vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)]],
            );
            if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape
                .shape
                .as_mut()
                .and_then(|shape| shape.geometry.as_mut())
            {
                set.polygons[0].outline.as_mut().unwrap().closed = true;
            }
            builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
        };
        let footprint = |items: Vec<prost_types::Any>| {
            builders::pack_any(
                &kiapi::board::types::FootprintInstance {
                    definition: Some(kiapi::board::types::Footprint {
                        items,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "kiapi.board.types.FootprintInstance",
            )
        };
        let plain = footprint(vec![builders::pack_any(
            &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0),
            "kiapi.board.types.BoardGraphicShape",
        )]);
        let mut items = vec![
            footprint(vec![closed_repeat()]),
            closed_repeat(),
            plain.clone(),
        ];
        let board_graphic = items[1].clone();

        keep_repeated_closing_points(&mut items);

        let sent =
            kiapi::board::types::FootprintInstance::decode(items[0].value.as_slice()).unwrap();
        let mut expected = kiapi::board::types::FootprintInstance::decode(
            footprint(vec![closed_repeat()]).value.as_slice(),
        )
        .unwrap();
        assert!(builders::open_repeated_closing_points(&mut expected));
        assert_eq!(sent, expected);
        assert!(builders::footprint_holds_open_polygon(&sent));
        assert_eq!(
            items[1], board_graphic,
            "a board graphic is not a footprint"
        );
        assert_eq!(items[2], plain);
    }

    // ─── replace_polygon_outline: every refusal, and the rebuild ───────────
    //
    // These guards sit between a caller's request and an `UpdateItems` that
    // KiCad applies to a live board. Until this module they were unreachable
    // without a running KiCad, so nothing checked that a refused request
    // leaves the shape alone — which is what a test has to prove, not just
    // that an `Err` comes back.

    fn no_rotation() -> Xform {
        Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: 0.0,
        }
    }

    fn square() -> Vec<(f64, f64)> {
        vec![(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]
    }

    /// The outline vertices of a polygon shape, in board nanometres.
    fn outline_of(shape: &kiapi::board::types::BoardGraphicShape) -> Vec<(i64, i64)> {
        geometry_points(shape.shape.as_ref().unwrap().geometry.as_ref().unwrap())
    }

    #[test]
    fn a_non_polygon_is_refused_by_name_and_left_alone() {
        let mut seg = builders::board_segment("F.SilkS", 0.1, 0.0, 0.0, 1.0, 0.0);
        let before = seg.clone();

        let err = replace_polygon_outline(&mut seg, "J2", "u-1", &square(), (0, 0), &no_rotation())
            .expect_err("a segment must not take a vertex list");

        let message = format!("{err:#}");
        assert!(
            message.contains("is a segment"),
            "the refusal must name the kind it found, so the caller knows why: {message}"
        );
        assert_eq!(
            seg, before,
            "a refused edit must not mutate the shape — the caller still sends it"
        );
    }

    #[test]
    fn fewer_than_three_points_is_refused_and_leaves_the_outline_intact() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[square()]);
        let before = outline_of(&poly);

        let err = replace_polygon_outline(
            &mut poly,
            "J2",
            "u-1",
            &[(0.0, 0.0), (1.0, 0.0)],
            (0, 0),
            &no_rotation(),
        )
        .expect_err("two points cannot be a polygon");

        assert!(format!("{err:#}").contains("at least 3 points"), "{err:#}");
        assert_eq!(
            outline_of(&poly),
            before,
            "the original outline must survive a refused edit"
        );
    }

    #[test]
    fn a_second_outline_is_refused_rather_than_discarded() {
        let mut poly = builders::board_polygon(
            "F.SilkS",
            0.1,
            true,
            &[square(), vec![(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)]],
        );
        let before = poly.clone();

        let err =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), (0, 0), &no_rotation())
                .expect_err("two outlines cannot be rebuilt as one");

        let message = format!("{err:#}");
        assert!(message.contains("2 outline(s)"), "{message}");
        assert_eq!(
            poly, before,
            "refusing is the whole point: rebuilding would delete the second outline"
        );
    }

    #[test]
    fn a_hole_is_refused_rather_than_discarded() {
        use kiapi::common::types::graphic_shape::Geometry;
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[square()]);
        // `board_polygon` cannot build a hole, so inject one.
        if let Some(Geometry::Polygon(ps)) = poly.shape.as_mut().and_then(|s| s.geometry.as_mut()) {
            ps.polygons[0].holes.push(kiapi::common::types::PolyLine {
                nodes: vec![],
                closed: true,
            });
        }
        let before = poly.clone();

        let err =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), (0, 0), &no_rotation())
                .expect_err("a cutout must not be silently dropped");

        assert!(format!("{err:#}").contains("1 hole(s)"), "{err:#}");
        assert_eq!(poly, before, "the cutout must still be there");
    }

    #[test]
    fn the_rebuilt_outline_is_closed_and_anchored() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(9.0, 9.0)]]);
        let anchor = (builders::mm_to_nm(100.0), builders::mm_to_nm(50.0));

        let kind =
            replace_polygon_outline(&mut poly, "J2", "u-1", &square(), anchor, &no_rotation())
                .expect("a single-outline polygon is editable");
        assert_eq!(kind, "polygon");

        // Footprint-local mm in, absolute board nm out: anchor + local.
        let expected: Vec<(i64, i64)> = square()
            .iter()
            .map(|&(x, y)| {
                (
                    anchor.0 + builders::mm_to_nm(x),
                    anchor.1 + builders::mm_to_nm(y),
                )
            })
            .collect();
        assert_eq!(outline_of(&poly), expected);

        use kiapi::common::types::graphic_shape::Geometry;
        let Some(Geometry::Polygon(ps)) = poly.shape.as_ref().and_then(|s| s.geometry.as_ref())
        else {
            panic!("still a polygon");
        };
        assert_eq!(ps.polygons.len(), 1, "exactly one outline is written");
        assert!(ps.polygons[0].holes.is_empty());
        assert!(
            ps.polygons[0].outline.as_ref().unwrap().closed,
            "an open outline renders as a polyline, not a filled pour"
        );
    }

    #[test]
    fn the_rebuilt_outline_follows_the_footprints_rotation() {
        let mut poly = builders::board_polygon("F.SilkS", 0.1, true, &[vec![(0.0, 0.0)]]);
        let anchor = (builders::mm_to_nm(10.0), builders::mm_to_nm(20.0));
        let rotate = Xform::Rotate {
            cx_nm: 0,
            cy_nm: 0,
            delta_deg: 90.0,
        };

        replace_polygon_outline(&mut poly, "J2", "u-1", &square(), anchor, &rotate)
            .expect("editable");

        // A point 2mm along local +X lands 2mm along board -Y at 90 degrees.
        // Getting this backwards mirrors the artwork, which reads as plausible
        // silkscreen and is exactly what nobody would notice in a diff.
        let got = outline_of(&poly);
        assert_eq!(got[0], anchor, "the first vertex is the anchor itself");
        assert_eq!(
            got[1],
            (anchor.0, anchor.1 - builders::mm_to_nm(2.0)),
            "local +X must rotate to board -Y"
        );
    }
}

#[cfg(test)]
mod stackup_tests {
    use super::*;
    use kiapi::board::board_stackup_layer::Details;
    use kiapi::board::types::BoardLayer;
    use kiapi::board::{
        BoardEdgeConnector, BoardEdgeConnectorType, BoardEdgeSettings, BoardFinish,
        BoardImpedanceControl, BoardStackup, BoardStackupDielectricLayer,
        BoardStackupDielectricProperties, BoardStackupDielectricType, BoardStackupLayer,
        BoardStackupLayerType, BoardStackupSilkscreenLayer, BoardStackupSoldermaskLayer,
        EdgePlating,
    };
    use kiapi::common::types::{Color, Distance};

    fn nm(value_nm: i64) -> Option<Distance> {
        Some(Distance { value_nm })
    }

    fn entry(layer: BoardLayer, kind: BoardStackupLayerType, thickness: i64) -> BoardStackupLayer {
        BoardStackupLayer {
            thickness: nm(thickness),
            layer: layer as i32,
            enabled: true,
            r#type: kind as i32,
            ..Default::default()
        }
    }

    fn sample() -> BoardStackup {
        let mut silk = entry(
            BoardLayer::BlFSilkS,
            BoardStackupLayerType::BsltSilkscreen,
            0,
        );
        silk.user_name = "F.Silkscreen".into();
        silk.details = Some(Details::Silkscreen(BoardStackupSilkscreenLayer {
            material_name: "Not specified".into(),
        }));

        let mut mask = entry(
            BoardLayer::BlFMask,
            BoardStackupLayerType::BsltSoldermask,
            10_000,
        );
        mask.color = Some(Color {
            r: 0.0,
            g: 0.5,
            b: 0.0,
            a: 1.0,
        });
        mask.details = Some(Details::Soldermask(BoardStackupSoldermaskLayer {
            epsilon_r: 3.3,
            loss_tangent: 0.0,
            material_name: "Not specified".into(),
            thickness: nm(10_000),
        }));

        let mut copper = entry(BoardLayer::BlFCu, BoardStackupLayerType::BsltCopper, 35_000);
        copper.material_name = "copper".into();

        // KiCad sends BL_UNDEFINED for a dielectric; this slot has two sub-layers.
        let mut core = entry(
            BoardLayer::BlUndefined,
            BoardStackupLayerType::BsltDielectric,
            200_000,
        );
        core.details = Some(Details::Dielectric(BoardStackupDielectricLayer {
            layer: vec![
                BoardStackupDielectricProperties {
                    epsilon_r: 4.5,
                    loss_tangent: 0.02,
                    material_name: "FR4".into(),
                    thickness: nm(200_000),
                    thickness_locked: true,
                    ..Default::default()
                },
                BoardStackupDielectricProperties {
                    epsilon_r: 4.4,
                    loss_tangent: 0.018,
                    material_name: "FR4".into(),
                    thickness: nm(100_000),
                    ..Default::default()
                },
            ],
            r#type: BoardStackupDielectricType::BsdtCore as i32,
        }));

        let mut inner = entry(
            BoardLayer::BlIn1Cu,
            BoardStackupLayerType::BsltCopper,
            15_200,
        );
        inner.enabled = false;

        BoardStackup {
            finish: Some(BoardFinish {
                type_name: "ENIG".into(),
            }),
            impedance: Some(BoardImpedanceControl {
                is_controlled: true,
            }),
            edge: Some(BoardEdgeSettings {
                connector: Some(BoardEdgeConnector {
                    r#type: BoardEdgeConnectorType::BectBeveled as i32,
                }),
                castellation: None,
                plating: Some(EdgePlating {
                    has_edge_plating: true,
                }),
            }),
            layers: vec![silk, mask, copper, core, inner],
        }
    }

    #[test]
    fn every_serialized_field_reaches_the_crate_type() {
        let stackup = stackup_from_proto(&sample());

        assert_eq!(stackup.finish, "ENIG");
        assert!(stackup.impedance_controlled);
        assert_eq!(stackup.edge_connector, "beveled");
        assert!(stackup.has_edge_plating);

        let [silk, mask, copper, core, inner] = stackup.layers.as_slice() else {
            panic!("five entries, in order: {:?}", stackup.layers);
        };
        assert_eq!(silk.layer.as_deref(), Some("F.SilkS"));
        assert_eq!(silk.kind, "silkscreen");
        assert_eq!(silk.user_name.as_deref(), Some("F.Silkscreen"));
        assert_eq!(silk.material, "Not specified");
        assert_eq!(silk.color, None, "no color unless the board specifies one");

        assert_eq!(mask.layer.as_deref(), Some("F.Mask"));
        assert_eq!(mask.kind, "soldermask");
        assert_eq!(mask.thickness_nm, 10_000);
        assert_eq!(mask.epsilon_r, Some(3.3));
        assert_eq!(mask.loss_tangent, Some(0.0));
        assert_eq!(mask.color.as_deref(), Some("#008000FF"));

        assert_eq!(copper.layer.as_deref(), Some("F.Cu"));
        assert_eq!(copper.material, "copper");
        assert_eq!(copper.thickness_nm, 35_000);
        assert_eq!(copper.epsilon_r, None);

        assert_eq!(core.layer, None, "a dielectric is not a board layer");
        assert_eq!(core.kind, "dielectric");
        assert_eq!(core.dielectric_type.as_deref(), Some("core"));
        assert_eq!(core.dielectric.len(), 2);
        assert_eq!(core.dielectric[1].thickness_nm, 100_000);
        assert_eq!(core.dielectric[1].epsilon_r, 4.4);
        assert!(core.dielectric[0].thickness_locked);

        assert_eq!(inner.layer.as_deref(), Some("In1.Cu"));
        assert!(!inner.enabled);
    }

    #[test]
    fn a_stackup_with_no_finish_or_edge_settings_reads_as_unset() {
        let stackup = stackup_from_proto(&BoardStackup::default());
        assert_eq!(stackup.finish, "");
        assert!(!stackup.impedance_controlled);
        assert_eq!(stackup.edge_connector, "unknown");
        assert!(!stackup.has_edge_plating);
        assert!(stackup.layers.is_empty());
    }
}

#[cfg(test)]
mod preflight_refusal_tests {
    use super::*;

    fn refusal() -> PreflightRefusal {
        PreflightRefusal::new(
            PreflightCause::Rotation {
                reference: "Y1".to_string(),
            },
            "cannot rotate footprint 'Y1' by a non-90° angle",
        )
    }

    /// Raised inside a batch, the refusal travels under `run_commit`'s
    /// "KiCad batch failed" context. It is classified by type, and its
    /// message is its own reason: KiCad's batch did not fail, Copperpour
    /// refused it.
    #[test]
    fn a_refusal_under_a_batch_context_is_copperpours_and_keeps_only_its_reason() {
        let error = anyhow::Error::new(refusal()).context("KiCad batch failed; changes dropped");
        let IpcFailure::Preflight(found) = IpcFailure::from_error(error) else {
            panic!("a typed refusal must not be read as KiCad's rejection");
        };
        assert_eq!(found, refusal());
        assert_eq!(
            IpcFailure::Preflight(found).message(),
            "cannot rotate footprint 'Y1' by a non-90° angle"
        );
    }

    #[test]
    fn the_same_words_without_the_marker_stay_a_rejection() {
        let error = anyhow::anyhow!("cannot rotate footprint 'Y1' by a non-90° angle");
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Rejected { status: None, .. }
        ));
    }

    fn rejected_status() -> anyhow::Error {
        ApiStatusError {
            code: kiapi::common::ApiStatusCode::AsBusy as i32,
            code_name: "AS_BUSY".into(),
            message: "busy".into(),
        }
        .into()
    }

    #[test]
    fn a_kicad_error_status_is_evidence_for_a_preflight_refusal() {
        let error = rejected_status();
        let context = PreflightRefusal::check_incomplete("the check could not complete", &error);
        let IpcFailure::Preflight(refusal) = IpcFailure::from_error(error.context(context)) else {
            panic!("the server's error status must survive Copperpour's check context");
        };
        assert_eq!(refusal.kicad_status.as_deref(), Some("AS_BUSY"));
    }

    #[test]
    fn an_unconfirmed_rollback_outranks_a_kicad_error_status() {
        let error = rejected_status().context(IpcOutcomeUnknown {
            command: "EndCommit".into(),
            reason: "the rollback was not confirmed".into(),
        });
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
    }

    #[test]
    fn a_readback_dial_failure_after_an_accepted_write_is_uncertain() {
        let error = verify_after_write::<()>(
            "DeleteItems",
            &Default::default(),
            "trace 'test-kiid'",
            Err(TransportUnreachable.into()),
        )
        .unwrap_err();
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
    }

    /// A check that failed because KiCad went away, or never answered, keeps
    /// that classification: it decides the file fallback and retry advice.
    #[test]
    fn an_incomplete_check_over_transport_loss_or_an_unknown_outcome_keeps_that_class() {
        let lost = anyhow::Error::new(TransportUnreachable);
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &lost);
        assert!(matches!(
            IpcFailure::from_error(lost.context(refusal)),
            IpcFailure::Unreachable { .. }
        ));

        let unknown = anyhow::Error::new(IpcOutcomeUnknown {
            command: "GetPadShapeAsPolygon".to_string(),
            reason: "receive timed out".to_string(),
        });
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &unknown);
        assert!(matches!(
            IpcFailure::from_error(unknown.context(refusal)),
            IpcFailure::Uncertain(_)
        ));
    }

    /// An incomplete check carries what it rests on in its reason, and the
    /// error chain says that cause once.
    #[test]
    fn an_incomplete_check_over_a_plain_failure_is_copperpours_and_says_its_cause_once() {
        let cause = anyhow::anyhow!("KiCad gave no copper outline for pad 1");
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &cause);
        let error = cause.context(refusal);
        assert_eq!(
            format!("{error:#}"),
            "the check could not complete: KiCad gave no copper outline for pad 1"
        );
        let IpcFailure::Preflight(found) = IpcFailure::from_error(error) else {
            panic!("an incomplete check is Copperpour's refusal");
        };
        assert_eq!(found.cause, PreflightCause::CheckIncomplete);
        assert_eq!(
            found.reason,
            "the check could not complete: KiCad gave no copper outline for pad 1"
        );
    }
}

#[cfg(test)]
mod pad_drill_offset_tests {
    use super::*;

    fn layer(offset: Option<kiapi::common::types::Vector2>) -> kiapi::board::types::PadStackLayer {
        kiapi::board::types::PadStackLayer {
            offset,
            ..Default::default()
        }
    }

    fn offset_nm(x_nm: i64, y_nm: i64) -> Option<kiapi::common::types::Vector2> {
        Some(kiapi::common::types::Vector2 { x_nm, y_nm })
    }

    /// The drill offset a live read reports is the copper layers' shared
    /// offset, the fact a saved read fills from `(drill … (offset …))`.
    #[test]
    fn agreeing_layer_offsets_become_the_drill_offset() {
        let layers = vec![layer(offset_nm(100_000, 0)), layer(offset_nm(100_000, 0))];
        assert_eq!(
            drill_offset_from_layers(&layers),
            Some(IpcVector2 { x: 0.1, y: 0.0 })
        );
    }

    /// Layers that disagree are not one offset: KiCad keeps one offset per
    /// pad, so a disagreement means something else wrote the stack, and the
    /// drill offset stays unset rather than guessing.
    #[test]
    fn disagreeing_layer_offsets_report_no_drill_offset() {
        let layers = vec![layer(offset_nm(100_000, 0)), layer(offset_nm(0, 100_000))];
        assert_eq!(drill_offset_from_layers(&layers), None);
    }

    /// No copper layer, or none carrying an offset, reports no offset.
    #[test]
    fn no_layer_offset_reports_no_drill_offset() {
        assert_eq!(drill_offset_from_layers(&[]), None);
        assert_eq!(drill_offset_from_layers(&[layer(None)]), None);
    }

    /// KiCad packs an absent offset as `{0, 0}` on every copper layer; it
    /// reports as null, like a saved read's absent clause.
    #[test]
    fn a_packed_zero_offset_reports_null() {
        let layers = vec![layer(offset_nm(0, 0)), layer(offset_nm(0, 0))];
        assert_eq!(drill_offset_from_layers(&layers), None);
        assert_eq!(offset_in_mm(offset_nm(0, 0)), None);
        assert_eq!(
            offset_in_mm(offset_nm(100_000, 0)),
            Some(IpcVector2 { x: 0.1, y: 0.0 })
        );
    }
}
