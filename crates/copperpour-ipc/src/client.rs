//! KiCad 10 IPC API client using NNG + Protocol Buffers.
//!
//! KiCad 10 exposes an IPC API over NNG (nanomsg-next-gen) using protobuf messages.
//! The transport is NNG req/rep over IPC (Unix sockets / Windows named pipes).
//!
//! Socket path: set by KICAD_API_SOCKET env var when KiCAD launches a plugin,
//! or can be manually specified.
//!
//! Protocol: ApiRequest envelope containing a google.protobuf.Any body → ApiResponse.

use crate::builders::{nm_to_mm, pack_any};
use crate::proto::kiapi;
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
mod reset_settings;
mod stitching;
mod teardrops;
#[cfg(feature = "test-hooks")]
pub mod test_hooks;
mod text_edit;
pub use footprint_pads::FootprintEditTargetError;
pub use reset_settings::{ResetSettings, update_resets_settings, with_library_pads};
pub use stitching::{
    generated_vias, refuse_generated_vias, stitching_area_vias, via_stitching_areas,
};
pub use teardrops::{
    DIFF_NODES_LIMIT, IpcTeardropApplied, IpcTeardropApplyOutcome, IpcTeardropEdit,
    IpcTeardropRefusal, IpcTeardropSettings, IpcTeardropTarget, IpcTeardropTargetKind,
    IpcTeardropZone, TEARDROP_SETTINGS_MIN_KICAD_VERSION, TeardropReadError, diff_nodes,
    legacy_teardrops_in_board_text, lost_via_teardrops_note, refuse_lost_via_teardrops,
    supports_teardrop_settings, teardrop_targets_from_items, without_unused_rule_area_settings,
};
pub use text_edit::TextTargetError;

mod commit;
mod documents;
mod drc;
mod erc;
mod errors;
mod footprint_read;
mod footprints;
mod gate;
mod items;
mod open_schematics;
mod tracks;
mod transport;
mod unread_fields;

// Re-exports keep every public path on `client::` exactly where it was before
// the module split (issue #742): nothing caller-visible moves.
pub use commit::{
    CommitBlocked, CommitDropped, IpcBatchRecovered, UnconfirmedCommit, UnexpectedCommitReply,
};
pub use drc::{CheckTaskEnded, CheckUnfinished};
pub use errors::{
    ApiStatusError, BoardTargetError, CommitGateTimeout, CreateItemRejection, DeleteItemRejection,
    FootprintTargetError, IpcDocumentObservationError, IpcEditorIdentityUnsupported, IpcFailure,
    IpcOutcomeUnknown, ItemRejection, ItemRejectionRollback, MalformedReply, PreflightCause,
    PreflightRefusal, TransportUnreachable, UnreachableReason, ambiguous_endpoint_message,
    dropped_commit_refusal, is_commit_gate_timeout, is_explicit_refusal, is_transport_unreachable,
    unreachable_candidates, unreachable_reason, write_refusal,
};
pub use footprint_read::MANDATORY_FOOTPRINT_FIELDS;
pub use items::{GET_ITEMS_BY_ID_NONE_FOUND, IpcItemCreation};
pub use tracks::AddedZone;
pub use transport::{HealthProbePayloadError, KiCadIpcClient, PingOutcome};

// Shared helpers that moved into a submodule but are used by sibling
// submodules through their `use super::*;` glob.
use commit::{LateReply, RecoveryWindow};
use documents::board_document_path;
use errors::{
    ItemRejectionDropped, missing_footprint, unreachable_error, unreachable_error_with_candidates,
};
use footprints::is_cardinal_rotation;
use items::{ItemStatusError, ensure_item_read_ok};
use transport::{BoundBoardTarget, Listed, unpack_health_response};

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

fn pad_type_name(value: i32) -> Option<String> {
    use kiapi::board::types::PadType;
    match PadType::try_from(value).ok()? {
        PadType::PtPth => Some("thru_hole".to_string()),
        PadType::PtSmd => Some("smd".to_string()),
        PadType::PtEdgeConnector => Some("edge_connector".to_string()),
        PadType::PtNpth => Some("np_thru_hole".to_string()),
        PadType::PtUnknown | PadType::PtNonComponent => None,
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
        Geometry::Ellipse(_) => "ellipse",
        Geometry::EllipseArc(_) => "ellipse_arc",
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
/// among `items`, and [`crate::builders::open_graphic_repeated_closing_points`]
/// to each board-level graphic (#1362), re-encoding only the items it changes,
/// so every other item, and every footprint or graphic without such an
/// outline, goes out byte for byte as the caller packed it.
fn keep_repeated_closing_points(items: &mut [prost_types::Any]) {
    for item in items.iter_mut() {
        if let Some(mut footprint) = decode_as::<kiapi::board::types::FootprintInstance>(
            item,
            "kiapi.board.types.FootprintInstance",
        ) {
            if crate::builders::open_repeated_closing_points(&mut footprint) {
                item.value = footprint.encode_to_vec();
            }
        } else if let Some(mut shape) = decode_as::<kiapi::board::types::BoardGraphicShape>(
            item,
            "kiapi.board.types.BoardGraphicShape",
        ) && crate::builders::open_graphic_repeated_closing_points(&mut shape)
        {
            item.value = shape.encode_to_vec();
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
        Geometry::Ellipse(e) => pts([&e.center, none, none, none], 1),
        Geometry::EllipseArc(e) => pts([&e.center, none, none, none], 1),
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
    use kiapi::board::board_stackup_layer::{ColorSpec, Details};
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
                color: match &layer.color_spec {
                    Some(ColorSpec::Color(color)) => Some(hex(color)),
                    _ => None,
                },
                color_name: match &layer.color_spec {
                    Some(ColorSpec::LayerColor(name)) => Some(name.clone()),
                    _ => None,
                },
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
    if !crate::builders::any_is(item, type_name) {
        return None;
    }
    M::decode(item.value.as_slice()).ok()
}

/// A KIID's textual value, or `""` when KiCad sent an item without one.
fn kiid_value(id: Option<kiapi::common::types::Kiid>) -> String {
    id.map(|id| id.value).unwrap_or_default()
}

fn kiids(ids: &[String]) -> Vec<kiapi::common::types::Kiid> {
    ids.iter()
        .map(|value| kiapi::common::types::Kiid {
            value: value.clone(),
        })
        .collect()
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
        // `delete_graphics` filters both live and file modes with `"shape"` for
        // shapes outside its known kind vocabulary (`pcb_board/graphics.rs`).
        Geometry::Ellipse(ellipse) => ("shape", ellipse.center.map(point_in_mm)),
        Geometry::EllipseArc(arc) => ("shape", arc.center.map(point_in_mm)),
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

fn header_for(
    document: kiapi::common::types::DocumentSpecifier,
) -> kiapi::common::types::ItemHeader {
    kiapi::common::types::ItemHeader {
        document: Some(document),
        container: None,
        field_mask: None,
    }
}

#[cfg(test)]
mod stackup_tests {
    use super::*;
    use kiapi::board::board_stackup_layer::{ColorSpec, Details};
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
        mask.color_spec = Some(ColorSpec::Color(Color {
            r: 0.0,
            g: 0.5,
            b: 0.0,
            a: 1.0,
        }));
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
        assert_eq!(mask.color_name, None, "KiCad 10 names no color");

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

    #[test]
    fn shape_kind_and_origin_reports_ellipses_as_shape() {
        use kiapi::common::types::{
            GraphicEllipseArcAttributes, GraphicEllipseAttributes, GraphicShape, Vector2,
            graphic_shape::Geometry,
        };
        let center = Some(Vector2 {
            x_nm: 10_000_000,
            y_nm: 20_000_000,
        });
        for geometry in [
            Geometry::Ellipse(GraphicEllipseAttributes {
                center,
                ..Default::default()
            }),
            Geometry::EllipseArc(GraphicEllipseArcAttributes {
                center,
                ..Default::default()
            }),
        ] {
            let shape = GraphicShape {
                geometry: Some(geometry),
                ..Default::default()
            };
            let (kind, origin) = shape_kind_and_origin(Some(&shape));
            assert_eq!(kind, "shape");
            assert_eq!(origin, Some(IpcVector2 { x: 10.0, y: 20.0 }));
        }
    }
}
