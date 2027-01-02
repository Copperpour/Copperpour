mod board_gate;
mod c3_metadata;
mod canonical_rotation;
mod closing_points;
mod custom_pads;
mod keep_upright;
mod kicad_11_graphics;
mod kicad_rounding;
mod kicad_version_clauses;
mod locked_children;
mod masked_copper;
mod model_zero;
mod net_ties;
mod owned_groups;
mod pad_metadata;
mod pad_zones;
mod pads;
mod parse_merge;
mod planner;
mod readback;
mod reopen_note;
mod rotated_graphics;
mod rule_areas;
mod solder_margins;
mod testpoints_routed;
mod text_resets;
mod user_text;

use super::*;
#[allow(unused_imports)]
pub(super) use super::{
    apply::*, library_footprint::*, normalize::*, owned_groups::*, plan::*, readback::*,
};

use crate::tools::library_footprint::test_margins::{
    NO_MARGINS, SOLDER_MARGIN_FOOTPRINTS, expected_margins, placed_margins,
};
use copperpour_ipc::builders;
pub(super) use copperpour_ipc::builders::field_text;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::{FootprintZoneFrame, within_a_turn};
use kiapi::common::types::ElectricalPinType;
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::tools::library::PadFabricationProperty;
use crate::tools::library_footprint::{LibraryPoint, PadZoneSettings};

pub(super) fn two_layers() -> CopperStack {
    CopperStack::new(2).unwrap()
}

/// The update as it goes to KiCad 10, whose captures these tests refresh.
pub(super) fn build_updated_instance(
    current: &kiapi::board::types::FootprintInstance,
    library: &LibraryFootprint,
    stack: CopperStack,
    net_codes: &BTreeMap<String, i32>,
    routed_nets: &BTreeSet<String>,
    resets: Resets,
) -> Result<PreparedUpdate> {
    super::apply::build_updated_instance(
        current,
        library,
        stack,
        net_codes,
        routed_nets,
        resets,
        FootprintZoneFrame::Board,
    )
}

pub(super) const KICAD_LIBRARY_FOOTPRINT: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/socket_kicad10.kicad_mod");

pub(super) const LIBRARY_FOOTPRINT: &str = r#"
(footprint "Socket"
  (version 20240108)
  (generator "copperpour")
  (layer "F.Cu")
  (descr "updated description")
  (tags "keyboard socket")
  (attr smd exclude_from_pos_files)
  (fp_line (start -1 -2) (end 3 4)
    (stroke (width 0.12) (type solid))
    (layer "F.SilkS"))
  (fp_poly (pts (xy -2 -1) (xy 2 -1) (xy 2 1) (xy -2 1))
    (stroke (width 0.05) (type solid))
    (fill none)
    (layer "B.CrtYd"))
  (pad "1" smd roundrect (at -2 0 15) (size 2 1)
    (layers "B.Cu" "B.Paste" "B.Mask")
    (roundrect_rratio 0.2))
  (pad "1" smd rect (at -1 0) (size 1 1) (layers "B.Cu"))
  (pad "2" thru_hole circle (at 2 0) (size 3 3)
    (layers "*.Cu" "*.Mask") (drill 1))
  (pad "3" smd rect (at 0 3) (size 1 1) (layers "F.Cu"))
  (fp_text reference "REF**" (at 0 -4 0) (layer "F.SilkS")
    (effects (font (size 1 1) (thickness 0.15))))
  (fp_text value "Socket" (at 0 4 0) (layer "F.Fab")
    (effects (font (size 1 1) (thickness 0.15))))
  (fp_text user "${REFERENCE}" (at 0 1.5 0) (layer "F.Fab")
    (uuid "f96c2efe-5925-4f74-81d2-f89a56f57e13")
    (effects (font (size 0.8 0.8) (thickness 0.11))))
  (property "Datasheet" "new-datasheet.pdf" (at 0 0) (layer "F.Fab") (hide yes))
  (property "Description" "new field description" (at 0 0) (layer "F.Fab") (hide yes))
  (model "../models/Socket.step"
    (offset (xyz 1 2 3))
    (scale (xyz -1 1 1))
    (rotate (xyz 90 0 45)))
)
"#;

pub(super) fn field(
    name: &str,
    value: &str,
    x: f64,
    y: f64,
    visible: bool,
) -> kiapi::board::types::Field {
    kiapi::board::types::Field {
        name: name.to_string(),
        visible,
        text: Some(kiapi::board::types::BoardText {
            text: Some(kiapi::common::types::Text {
                position: Some(builders::vec2(x, y)),
                attributes: Some(kiapi::common::types::TextAttributes {
                    size: Some(builders::vec2(1.25, 1.25)),
                    angle: Some(kiapi::common::types::Angle {
                        value_degrees: 17.0,
                    }),
                    mirrored: true,
                    ..Default::default()
                }),
                text: value.to_string(),
                ..Default::default()
            }),
            layer: kiapi::board::types::BoardLayer::BlBSilkS as i32,
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) fn current_pad(number: &str, net_name: &str, net_code: i32) -> prost_types::Any {
    builders::pack_any(
        &kiapi::board::types::Pad {
            id: Some(kiapi::common::types::Kiid {
                value: format!("old-pad-{number}-{net_code}"),
            }),
            number: number.to_string(),
            net: Some(kiapi::board::types::Net {
                code: Some(kiapi::board::types::NetCode { value: net_code }),
                name: net_name.to_string(),
            }),
            position: Some(builders::vec2(100.0, 50.0)),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    )
}

pub(super) fn current_instance(
    layer: kiapi::board::types::BoardLayer,
) -> kiapi::board::types::FootprintInstance {
    let reference = field("Reference", "SW1", 101.0, 48.0, true);
    let value = field("Value", "Socket Value", 99.0, 52.0, false);
    kiapi::board::types::FootprintInstance {
        id: Some(kiapi::common::types::Kiid {
            value: "instance-kiid".to_string(),
        }),
        position: Some(builders::vec2(100.0, 50.0)),
        orientation: Some(kiapi::common::types::Angle {
            value_degrees: 37.0,
        }),
        layer: layer as i32,
        locked: kiapi::common::types::LockedState::LsLocked as i32,
        definition: Some(kiapi::board::types::Footprint {
            id: Some(kiapi::common::types::LibraryIdentifier {
                library_nickname: "Test".to_string(),
                entry_name: "Socket".to_string(),
            }),
            reference_field: Some(reference.clone()),
            value_field: Some(value.clone()),
            items: vec![current_pad("1", "ROW1", 11), current_pad("2", "COL1", 12)],
            ..Default::default()
        }),
        reference_field: Some(reference),
        value_field: Some(value),
        datasheet_field: Some(field("Datasheet", "placed-datasheet", 0.0, 0.0, false)),
        description_field: Some(field("Description", "placed-description", 0.0, 0.0, false)),
        attributes: Some(kiapi::board::types::FootprintAttributes {
            not_in_schematic: false,
            exclude_from_bill_of_materials: true,
            do_not_populate: true,
            ..Default::default()
        }),
        overrides: Some(kiapi::board::types::FootprintDesignRuleOverrides {
            copper_clearance: Some(builders::distance(0.3)),
            ..Default::default()
        }),
        symbol_path: Some(kiapi::common::types::SheetPath {
            path: vec![kiapi::common::types::Kiid {
                value: "sheet-kiid".to_string(),
            }],
            path_human_readable: "/Keyboard".to_string(),
        }),
        symbol_sheet_name: "Keyboard".to_string(),
        symbol_sheet_filename: "keyboard.kicad_sch".to_string(),
        symbol_footprint_filters: "Test:*".to_string(),
        parent: None,
        // KiCad 10.0.7+ fields; this instance has none, like 10.0.6's.
        embedded_files: None,
        variants: vec![],
        symbol_units: vec![],
        custom_properties: vec![],
    }
}

pub(super) fn decoded_pads(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<kiapi::board::types::Pad> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .collect()
}

pub(super) fn decoded_custom_fields(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<kiapi::board::types::Field> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Field"))
        .map(|item| {
            kiapi::board::types::Field::decode(item.value.as_slice())
                .expect("custom field must decode")
        })
        .collect()
}

pub(super) fn field_text_value(field: &kiapi::board::types::Field) -> &str {
    field
        .text
        .as_ref()
        .and_then(|text| text.text.as_ref())
        .map(|text| text.text.as_str())
        .unwrap_or_default()
}

pub(super) const INNER_PAD_R0402: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/inner_layer_refresh_r0402.kicad_mod");

pub(super) fn plan_item(reference: &str, library_id: Option<&str>, kiid: &str) -> prost_types::Any {
    let mut instance = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    instance.id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    instance.reference_field = Some(field("Reference", reference, 101.0, 48.0, true));
    if let Some(definition) = instance.definition.as_mut() {
        definition.reference_field = instance.reference_field.clone();
        definition.id = library_id.map(|library_id| {
            let (nickname, entry) = library_id.split_once(':').unwrap();
            kiapi::common::types::LibraryIdentifier {
                library_nickname: nickname.to_string(),
                entry_name: entry.to_string(),
            }
        });
    }
    builders::pack_any(&instance, "kiapi.board.types.FootprintInstance")
}

/// A board beside a project library `nickname` holding `entry`.
pub(super) fn library_project(
    nickname: &str,
    entry: &str,
    source: &str,
) -> (tempfile::TempDir, std::path::PathBuf) {
    libraries_project(&[(nickname, entry, source)])
}

/// A board beside project libraries holding each `(nickname, entry,
/// source)`.
pub(super) fn libraries_project(
    entries: &[(&str, &str, &str)],
) -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let mut nicknames = BTreeSet::new();
    for (nickname, entry, source) in entries {
        let library_dir = temp.path().join(format!("{nickname}.pretty"));
        std::fs::create_dir_all(&library_dir).unwrap();
        std::fs::write(library_dir.join(format!("{entry}.kicad_mod")), source).unwrap();
        nicknames.insert(*nickname);
    }
    let libraries = nicknames
            .iter()
            .map(|nickname| format!("(lib (name \"{nickname}\") (type \"KiCad\") (uri \"${{KIPRJMOD}}/{nickname}.pretty\") (options \"\") (descr \"\"))"))
            .collect::<String>();
    std::fs::write(
        temp.path().join("fp-lib-table"),
        format!("(fp_lib_table {libraries})"),
    )
    .unwrap();
    (temp, board)
}

pub(super) fn plan_fixture() -> (tempfile::TempDir, std::path::PathBuf, Vec<prost_types::Any>) {
    let (temp, board) = library_project("Test", "Socket", KICAD_LIBRARY_FOOTPRINT);
    let items = vec![
        plan_item("SW2", Some("Test:Socket"), "kiid-2"),
        plan_item("TP1", None, "kiid-3"),
        plan_item("SW1", Some("Test:Socket"), "kiid-1"),
    ];
    (temp, board, items)
}

pub(super) use copperpour_tool_api::test_support::ctx_talking_to as test_context;
pub(super) use copperpour_tool_api::test_support::result_json;

/// Stock `Capacitor_SMD:C_0603_1608Metric` instances as KiCad 10.0.6
/// reported them over IPC: placed from the library, then after this tool
/// refreshed them. Provenance is in `c_0603_ipc.README.md`.
pub(super) const C_0603_CAPTURES: [(&str, &[u8]); 6] = [
    (
        "loaded_front_0",
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_0.ipc.bin"),
    ),
    (
        "loaded_front_180",
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_180.ipc.bin"
        ),
    ),
    (
        "loaded_back_90",
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_back_90.ipc.bin"),
    ),
    (
        "refreshed_front_0",
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/c_0603_refreshed_front_0.ipc.bin"
        ),
    ),
    (
        "refreshed_front_180",
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/c_0603_refreshed_front_180.ipc.bin"
        ),
    ),
    (
        "refreshed_back_90",
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/c_0603_refreshed_back_90.ipc.bin"
        ),
    ),
];

pub(super) fn c_0603_capture(name: &str) -> kiapi::board::types::FootprintInstance {
    let (_, bytes) = C_0603_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == name)
        .unwrap();
    kiapi::board::types::FootprintInstance::decode(*bytes).unwrap()
}

/// Four stock footprints as KiCad 10.0.8 reported them over IPC (#254).
/// Provenance is in `issue_254_ipc.README.md`.
pub(super) const ISSUE_254_CAPTURES: [(&str, &[u8]); 4] = [
    (
        "J1",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_254_j1.ipc.bin"),
    ),
    (
        "J2",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_254_j2.ipc.bin"),
    ),
    (
        "H1",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_254_h1.ipc.bin"),
    ),
    (
        "H2",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_254_h2.ipc.bin"),
    ),
];

/// The captures' stock libraries as `(nickname, entry, source)`.
pub(super) const ISSUE_254_LIBRARIES: [(&str, &str, &str); 3] = [
    (
        "Connector_PinHeader_1.27mm",
        "PinHeader_2x10_P1.27mm_Vertical",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_254_pinheader_2x10_p1.27mm_vertical_kicad10.kicad_mod"
        ),
    ),
    (
        "Connector_Coaxial",
        "BNC_TEConnectivity_1478035_Horizontal",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_254_bnc_teconnectivity_1478035_horizontal_kicad10.kicad_mod"
        ),
    ),
    (
        "MountingHole",
        "MountingHole_3.2mm_M3",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_254_mountinghole_3.2mm_m3_kicad10.kicad_mod"
        ),
    ),
];

/// A refresh takes the same footprint from a file KiCad 11 saved, whose
/// footprint is nested in a `(kicad_footprint_lib …)`, as from the KiCad 10
/// file (#1760).
#[test]
fn a_footprint_in_a_kicad_11_root_is_read_for_the_refresh() {
    let read = |source: &str| {
        let library = parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", source).unwrap();
        (
            library.pads.len(),
            library.graphics.len(),
            library.models,
            library.definition,
        )
    };
    let nested = read(include_str!(
        "../../../../copperpour-core/tests/fixtures/footprint_lib_root_kicad11.kicad_mod"
    ));
    assert_eq!(nested.0, 2);
    assert_eq!(
        nested,
        read(include_str!(
            "../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
        ))
    );
}

/// `current` and the update built for it from its entry in `libraries`,
/// given as `(nickname, entry, source)`.
pub(super) fn refresh_from_library(
    current: kiapi::board::types::FootprintInstance,
    libraries: &[(&str, &str, &str)],
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
) {
    refresh_with(current, libraries, Resets::default())
}

/// [`refresh_from_library`] with `resets`.
pub(super) fn refresh_with(
    current: kiapi::board::types::FootprintInstance,
    libraries: &[(&str, &str, &str)],
    resets: Resets,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
) {
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (nickname, entry, source) = libraries
        .iter()
        .copied()
        .find(|(nickname, entry, _)| *nickname == id.library_nickname && *entry == id.entry_name)
        .unwrap();
    let library = parse_library_footprint(&format!("{nickname}:{entry}"), source).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (current, updated)
}

/// `instance`'s circles as centre and radius point in nm, sorted.
pub(super) fn circle_points(instance: &kiapi::board::types::FootprintInstance) -> Vec<[i64; 4]> {
    let mut points = instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
        .filter_map(|item| {
            let shape = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                .unwrap()
                .shape?;
            let Some(kiapi::common::types::graphic_shape::Geometry::Circle(circle)) =
                shape.geometry
            else {
                return None;
            };
            let (center, radius_point) = (circle.center.unwrap(), circle.radius_point.unwrap());
            Some([
                center.x_nm,
                center.y_nm,
                radius_point.x_nm,
                radius_point.y_nm,
            ])
        })
        .collect::<Vec<_>>();
    points.sort_unstable();
    points
}

pub(super) fn graphics_changed(
    current: &kiapi::board::types::FootprintInstance,
    updated: &kiapi::board::types::FootprintInstance,
) -> bool {
    changed_domains(current, updated)
        .unwrap()
        .contains(&ChangedDomain::Graphics)
}

#[derive(Default)]
pub(super) struct MutationCapture {
    pub(super) begin_count: usize,
    pub(super) update_batches: Vec<usize>,
    updated_items: Vec<Vec<prost_types::Any>>,
    commit_actions: Vec<kiapi::common::commands::CommitAction>,
}

pub(super) struct PlannerMock {
    pub(super) kicad: crate::test_support::MockIpcServer,
    pub(super) capture: std::sync::Arc<std::sync::Mutex<MutationCapture>>,
    native_board: std::sync::Arc<std::sync::Mutex<String>>,
    faulty_reply: std::sync::Arc<std::sync::Mutex<Option<FaultyReply>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FaultyReply {
    MissingInventory,
    WrongInventoryReply,
    WrongInventoryItem,
    DuplicateInventoryId,
    WrongInventoryBoard,
    MissingBeginPayload,
    WrongBeginPayload,
    MissingPublishPayload,
    WrongPublishPayload,
    WrongDropPayload,
    // KiCad refusing the footprint read, the commit, the update, or the
    // update and then its drop, with a status.
    RefusedInventory(kiapi::common::ApiStatusCode),
    RefusedBegin(kiapi::common::ApiStatusCode),
    RefusedUpdate(kiapi::common::ApiStatusCode),
    RefusedUpdateAndDrop(kiapi::common::ApiStatusCode),
    // KiCad refusing the footprint read after a commit, with a status: the
    // readback of an applied update.
    RefusedReadback(kiapi::common::ApiStatusCode),
}

/// KiCad's reply refusing a command with `status`.
pub(super) fn api_refusal(status: kiapi::common::ApiStatusCode) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: "the double refuses the command".to_string(),
        }),
        header: None,
        message: None,
    }
}

/// Simulates KiCad 10.0.6+ regenerating every child's read-only `parent`
/// KIID to the parent footprint's KIID when `UpdateItems` commits.
pub(super) fn populate_child_parents(item: &prost_types::Any) -> prost_types::Any {
    let mut instance =
        kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
    let Some(fp_id) = instance.id.clone() else {
        return item.clone();
    };
    for field in [
        &mut instance.reference_field,
        &mut instance.value_field,
        &mut instance.datasheet_field,
        &mut instance.description_field,
    ] {
        if let Some(text) = field.as_mut().and_then(|field| field.text.as_mut()) {
            text.parent = Some(fp_id.clone());
        }
    }
    if let Some(definition) = instance.definition.as_mut() {
        for child in &mut definition.items {
            if child.type_url.ends_with("kiapi.board.types.Pad") {
                let mut pad = kiapi::board::types::Pad::decode(child.value.as_slice()).unwrap();
                pad.parent = Some(fp_id.clone());
                if let Some(stack) = pad.pad_stack.as_mut() {
                    for layer in &mut stack.copper_layers {
                        for shape in &mut layer.custom_shapes {
                            shape.parent = Some(fp_id.clone());
                        }
                    }
                }
                *child = builders::pack_any(&pad, "kiapi.board.types.Pad");
            } else if child
                .type_url
                .ends_with("kiapi.board.types.BoardGraphicShape")
            {
                let mut shape =
                    kiapi::board::types::BoardGraphicShape::decode(child.value.as_slice()).unwrap();
                shape.parent = Some(fp_id.clone());
                *child = builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
            } else if child.type_url.ends_with("kiapi.board.types.BoardText") {
                let mut text =
                    kiapi::board::types::BoardText::decode(child.value.as_slice()).unwrap();
                text.parent = Some(fp_id.clone());
                *child = builders::pack_any(&text, "kiapi.board.types.BoardText");
            } else if child.type_url.ends_with("kiapi.board.types.Field") {
                let mut field = kiapi::board::types::Field::decode(child.value.as_slice()).unwrap();
                if let Some(text) = field.text.as_mut() {
                    text.parent = Some(fp_id.clone());
                }
                *child = builders::pack_any(&field, "kiapi.board.types.Field");
            } else if child.type_url.ends_with("kiapi.board.types.ReferencePoint") {
                let mut point =
                    kiapi::board::types::ReferencePoint::decode(child.value.as_slice()).unwrap();
                point.parent = Some(fp_id.clone());
                *child = builders::pack_any(&point, "kiapi.board.types.ReferencePoint");
            }
        }
    }
    builders::pack_any(&instance, "kiapi.board.types.FootprintInstance")
}

pub(super) fn api_ok() -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message: None,
    }
}

pub(super) fn api_reply(message: prost_types::Any) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        message: Some(message),
        ..api_ok()
    }
}

/// The KiCad these tests plan against unless they say otherwise.
pub(super) fn kicad_10_0_8() -> copperpour_ipc::IpcKiCadVersion {
    copperpour_ipc::IpcKiCadVersion {
        major: 10,
        minor: 0,
        patch: 8,
        full_version: "10.0.8".to_string(),
    }
}

pub(super) fn spawn_planner_mock(
    board: &Path,
    footprint: prost_types::Any,
    fail_update: bool,
) -> PlannerMock {
    spawn_planner_mock_keeping(board, vec![footprint], fail_update, true)
}

/// `keeps_updates` off answers later reads with the board as it was, like
/// a KiCad that accepted the update but dropped what it could not take.
pub(super) fn spawn_planner_mock_keeping(
    board: &Path,
    footprints: Vec<prost_types::Any>,
    fail_update: bool,
    keeps_updates: bool,
) -> PlannerMock {
    spawn_planner_mock_on(board, footprints, fail_update, keeps_updates, (10, 0, 8))
}

/// The mock as a KiCad of `version` (major, minor, patch).
pub(super) fn spawn_planner_mock_on(
    board: &Path,
    footprints: Vec<prost_types::Any>,
    fail_update: bool,
    keeps_updates: bool,
    version: (u32, u32, u32),
) -> PlannerMock {
    spawn_planner_mock_with_readback(
        board,
        footprints,
        fail_update,
        keeps_updates,
        version,
        version >= (10, 0, 6),
        None,
    )
}

/// The mock with explicit control over whether `UpdateItems` regenerates
/// child `parent` KIIDs or returns a fixed post-commit readback list.
pub(super) fn spawn_planner_mock_with_readback(
    board: &Path,
    footprints: Vec<prost_types::Any>,
    fail_update: bool,
    keeps_updates: bool,
    version: (u32, u32, u32),
    regenerate_child_parents: bool,
    post_commit_readback: Option<Vec<prost_types::Any>>,
) -> PlannerMock {
    let board_name = board.to_string_lossy().to_string();
    let capture = std::sync::Arc::new(std::sync::Mutex::new(MutationCapture::default()));
    let captured = capture.clone();
    let faulty_reply = std::sync::Arc::new(std::sync::Mutex::new(None));
    let fault = faulty_reply.clone();
    // One bare footprint per item, so existing tests pass the group guard.
    let native_board = format!(
        "(kicad_pcb {})",
        footprints
            .iter()
            .filter_map(|item| {
                let instance =
                    kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()?;
                let uuid = instance.id?.value;
                Some(format!(
                    "(footprint \"Mock:Part\" (uuid \"{uuid}\") (pad \"1\" \
                     (property pad_prop_bga) (zone_layer_connections \"In1.Cu\") (teardrops)))"
                ))
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    let native_board = std::sync::Arc::new(std::sync::Mutex::new(native_board));
    let serialized_board = native_board.clone();
    let footprints = std::sync::Mutex::new(footprints);
    let before_commit = std::sync::Mutex::new(Vec::new());
    let kicad = crate::test_support::MockIpcServer::spawn("footprint-update", move |request| {
        let message = request.message.expect("request message");
        let faulty_reply = *fault.lock().unwrap();
        if message.type_url.ends_with("GetVersion") {
            let (major, minor, patch) = version;
            api_reply(builders::pack_any(
                &kiapi::common::commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major,
                        minor,
                        patch,
                        full_version: format!("{major}.{minor}.{patch}"),
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            ))
        } else if message.type_url.ends_with("GetOpenDocuments") {
            api_reply(builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                board_name.clone(),
                            ),
                        ),
                        project: None,
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if message.type_url.ends_with("SaveDocumentToString") {
            let command =
                kiapi::common::commands::SaveDocumentToString::decode(message.value.as_slice())
                    .unwrap();
            api_reply(builders::pack_any(
                &kiapi::common::commands::SavedDocumentResponse {
                    document: command.document,
                    contents: serialized_board.lock().unwrap().clone(),
                },
                "kiapi.common.commands.SavedDocumentResponse",
            ))
        } else if message.type_url.ends_with("GetItems") {
            let command =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            let is_footprint_inventory =
                command.types == [kiapi::common::types::KiCadObjectType::KotPcbFootprint as i32];
            let items = if is_footprint_inventory {
                if faulty_reply == Some(FaultyReply::MissingInventory) {
                    return api_ok();
                }
                if let Some(FaultyReply::RefusedInventory(status)) = faulty_reply {
                    return api_refusal(status);
                }
                if let Some(FaultyReply::RefusedReadback(status)) = faulty_reply
                    && captured
                        .lock()
                        .unwrap()
                        .commit_actions
                        .contains(&kiapi::common::commands::CommitAction::CmaCommit)
                {
                    return api_refusal(status);
                }
                if faulty_reply == Some(FaultyReply::WrongInventoryItem) {
                    vec![prost_types::Any {
                        type_url: "type.googleapis.com/kiapi.common.commands.Ping".to_string(),
                        value: vec![],
                    }]
                } else {
                    let mut items = footprints.lock().unwrap().clone();
                    if faulty_reply == Some(FaultyReply::DuplicateInventoryId) {
                        items.push(items[0].clone());
                    }
                    items
                }
            } else {
                Vec::new()
            };
            api_reply(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: (is_footprint_inventory
                        && faulty_reply == Some(FaultyReply::WrongInventoryBoard))
                    .then(|| {
                        use kiapi::common::types::{
                            DocumentSpecifier, document_specifier::Identifier,
                        };
                        let header = command.header.unwrap();
                        let document = DocumentSpecifier {
                            identifier: Some(Identifier::BoardFilename(
                                "different.kicad_pcb".into(),
                            )),
                            ..header.document.unwrap()
                        };
                        kiapi::common::types::ItemHeader {
                            document: Some(document),
                            ..Default::default()
                        }
                    }),
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                if is_footprint_inventory && faulty_reply == Some(FaultyReply::WrongInventoryReply)
                {
                    "kiapi.common.commands.BeginCommitResponse"
                } else {
                    "kiapi.common.commands.GetItemsResponse"
                },
            ))
        } else if message.type_url.ends_with("GetBoardEnabledLayers") {
            let command =
                kiapi::board::commands::GetBoardEnabledLayers::decode(message.value.as_slice())
                    .unwrap();
            assert_eq!(
                command.board.and_then(|board| board.identifier),
                Some(
                    kiapi::common::types::document_specifier::Identifier::BoardFilename(
                        board_name.clone()
                    )
                ),
                "the stack is read from the board being updated"
            );
            api_reply(builders::pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: 2,
                    layers: vec![
                        kiapi::board::types::BoardLayer::BlFCu as i32,
                        kiapi::board::types::BoardLayer::BlBCu as i32,
                        kiapi::board::types::BoardLayer::BlEdgeCuts as i32,
                    ],
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            ))
        } else if message.type_url.ends_with("GetNets") {
            api_reply(builders::pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: vec![builders::net("ROW1", 11), builders::net("COL1", 12)],
                },
                "kiapi.board.commands.NetsResponse",
            ))
        } else if message.type_url.ends_with("BeginCommit") {
            captured.lock().unwrap().begin_count += 1;
            if faulty_reply == Some(FaultyReply::MissingBeginPayload) {
                return api_ok();
            }
            if let Some(FaultyReply::RefusedBegin(status)) = faulty_reply {
                return api_refusal(status);
            }
            *before_commit.lock().unwrap() = footprints.lock().unwrap().clone();
            api_reply(builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "commit-1".to_string(),
                    }),
                },
                if faulty_reply == Some(FaultyReply::WrongBeginPayload) {
                    "kiapi.common.commands.GetItemsResponse"
                } else {
                    "kiapi.common.commands.BeginCommitResponse"
                },
            ))
        } else if message.type_url.ends_with("UpdateItems") {
            let update =
                kiapi::common::commands::UpdateItems::decode(message.value.as_slice()).unwrap();
            {
                let mut guard = captured.lock().unwrap();
                guard.update_batches.push(update.items.len());
                guard.updated_items.push(update.items.clone());
            }
            if let Some(
                FaultyReply::RefusedUpdate(status) | FaultyReply::RefusedUpdateAndDrop(status),
            ) = faulty_reply
            {
                return api_refusal(status);
            }
            let accepted = if fail_update {
                update.items.len().saturating_sub(1)
            } else {
                update.items.len()
            };
            if let Some(override_readback) = post_commit_readback.clone() {
                *footprints.lock().unwrap() = override_readback;
            } else if keeps_updates {
                let mut stored = footprints.lock().unwrap();
                for updated in &update.items[..accepted] {
                    let stored_item = if regenerate_child_parents {
                        populate_child_parents(updated)
                    } else {
                        updated.clone()
                    };
                    let updated_id =
                        kiapi::board::types::FootprintInstance::decode(updated.value.as_slice())
                            .ok()
                            .and_then(|fp| fp.id.map(|id| id.value));
                    if let Some(slot) = stored.iter_mut().find(|existing| {
                        kiapi::board::types::FootprintInstance::decode(existing.value.as_slice())
                            .ok()
                            .and_then(|fp| fp.id.map(|id| id.value))
                            == updated_id
                    }) {
                        *slot = stored_item;
                    } else {
                        stored.push(stored_item);
                    }
                }
            }
            let updated_items = update
                .items
                .into_iter()
                .enumerate()
                .map(|(index, item)| kiapi::common::commands::ItemUpdateResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code: if index >= accepted {
                            kiapi::common::commands::ItemStatusCode::IscInvalidData as i32
                        } else {
                            kiapi::common::commands::ItemStatusCode::IscOk as i32
                        },
                        error_message: if index >= accepted {
                            "mock update failure".to_string()
                        } else {
                            String::new()
                        },
                    }),
                    item: Some(item),
                })
                .collect();
            api_reply(builders::pack_any(
                &kiapi::common::commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items,
                },
                "kiapi.common.commands.UpdateItemsResponse",
            ))
        } else if message.type_url.ends_with("EndCommit") {
            let end = kiapi::common::commands::EndCommit::decode(message.value.as_slice()).unwrap();
            captured.lock().unwrap().commit_actions.push(end.action());
            use kiapi::common::commands::CommitAction::{CmaCommit, CmaDrop};
            match (end.action(), faulty_reply) {
                (CmaCommit, Some(FaultyReply::MissingPublishPayload)) => return api_ok(),
                (CmaCommit, Some(FaultyReply::WrongPublishPayload))
                | (CmaDrop, Some(FaultyReply::WrongDropPayload)) => {
                    return api_reply(prost_types::Any {
                        type_url: "type.googleapis.com/kiapi.common.commands.Ping".to_string(),
                        value: vec![],
                    });
                }
                (CmaDrop, Some(FaultyReply::RefusedUpdateAndDrop(status))) => {
                    return api_refusal(status);
                }
                _ => {}
            }
            if end.action() == CmaDrop {
                *footprints.lock().unwrap() = std::mem::take(&mut *before_commit.lock().unwrap());
            }
            api_reply(builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            ))
        } else {
            panic!("unexpected mock request {}", message.type_url);
        }
    });
    PlannerMock {
        kicad,
        capture,
        native_board,
        faulty_reply,
    }
}

/// The library's Reference and Value effects as KiCad saved them in
/// `socket_kicad10.kicad_mod`: size 1 1, thickness 0.15, at (0, -4) and
/// (0, 4). Restated here as the oracle, not read from the parser.
pub(super) const LIBRARY_SIZE_MM: [f64; 2] = [1.0, 1.0];

pub(super) const LIBRARY_THICKNESS_MM: f64 = 0.15;

/// `current_instance` places its fields at size 1.25 mm.
pub(super) const PLACED_SIZE_MM: [f64; 2] = [1.25, 1.25];

pub(super) const BOTH: Resets = Resets {
    sizes_and_styles: true,
    positions: true,
    content: false,
    fabrication_attributes: false,
    clearance_overrides: false,
};

pub(super) const STYLES: Resets = Resets {
    sizes_and_styles: true,
    positions: false,
    content: false,
    fabrication_attributes: false,
    clearance_overrides: false,
};

pub(super) const POSITIONS: Resets = Resets {
    sizes_and_styles: false,
    positions: true,
    content: false,
    fabrication_attributes: false,
    clearance_overrides: false,
};

pub(super) const CONTENT: Resets = Resets {
    sizes_and_styles: false,
    positions: false,
    content: true,
    fabrication_attributes: false,
    clearance_overrides: false,
};

pub(super) const FABRICATION: Resets = Resets {
    sizes_and_styles: false,
    positions: false,
    content: false,
    fabrication_attributes: true,
    clearance_overrides: false,
};

pub(super) const CLEARANCE: Resets = Resets {
    sizes_and_styles: false,
    positions: false,
    content: false,
    fabrication_attributes: false,
    clearance_overrides: true,
};

pub(super) async fn served(url: &str) -> crate::mcp::handler::McpHandler {
    crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: url.to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

pub(super) async fn served_call(
    handler: &crate::mcp::handler::McpHandler,
    arguments: serde_json::Value,
) -> crate::mcp::protocol::CallToolResult {
    let response = handler
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "update_footprints_from_library", "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    serde_json::from_value(response.result.expect("a result")).unwrap()
}

/// Dry run, then apply with its revision, both through served dispatch.
pub(super) async fn served_reset(
    keeps_updates: bool,
) -> (crate::mcp::protocol::CallToolResult, PlannerMock) {
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock_keeping(&board, vec![items[2].clone()], false, keeps_updates);
    let handler = served(mock.kicad.address()).await;
    let arguments = serde_json::json!({
        "board": board,
        "references": ["SW1"],
        "reset_text_sizes_and_styles": true
    });
    let plan = result_json(&served_call(&handler, arguments.clone()).await);
    assert_eq!(plan["status"], "ready", "{plan}");
    // The pad from the library has no teardrop settings or zone connections,
    // the board's has. Its fabrication property is the library's.
    let named = plan["not_carried"].to_string();
    assert!(
        named.contains("teardrop settings of pad(s) SW1 (1)"),
        "{plan}"
    );
    assert!(
        named.contains("zone connections of pad(s) SW1 (1)"),
        "{plan}"
    );
    assert!(!named.contains("fabrication property of"), "{plan}");
    let change = &plan["changes"][0];
    assert!(
        change["changed_domains"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("text_effects"))
    );
    assert_eq!(change["text_effects"][0]["field"], "Reference");
    assert_eq!(
        change["text_effects"][0]["after"]["thickness_mm"],
        LIBRARY_THICKNESS_MM
    );
    let mut apply = arguments;
    apply["dry_run"] = serde_json::json!(false);
    apply["expected_plan_revision"] = serde_json::json!("stale");
    let stale = result_json(&served_call(&handler, apply.clone()).await);
    assert!(stale.get("not_carried").is_none(), "{stale}");
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    (served_call(&handler, apply).await, mock)
}

// ─── #283: pad fabrication properties and reference points ──────────────

/// KiCad 10.0.8's stock `Package_DFN_QFN.pretty/
/// DFN-14-1EP_3x4.5mm_P0.65mm_EP1.65x4.25mm_ThermalVias.kicad_mod`,
/// unchanged: `(property pad_prop_heatsink)` on its eight thermal-via pads.
pub(super) const ISSUE_283_DFN14: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_283_dfn14_thermalvias_kicad10.kicad_mod"
);

pub(super) const ISSUE_283_DFN14_ID: &str =
    "Package_DFN_QFN:DFN-14-1EP_3x4.5mm_P0.65mm_EP1.65x4.25mm_ThermalVias";

/// KiCad 10.0.8's stock `Package_DIP.pretty/DIP-8_W7.62mm.kicad_mod`,
/// unchanged: one `(point (at 3.81 3.81) (size 1.27) (layer "F.Fab"))`.
pub(super) const ISSUE_283_DIP8: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/issue_283_dip8_kicad10.kicad_mod");

pub(super) const ISSUE_283_DIP8_ID: &str = "Package_DIP:DIP-8_W7.62mm";

pub(super) fn kicad(major: u32, minor: u32, patch: u32) -> copperpour_ipc::IpcKiCadVersion {
    copperpour_ipc::IpcKiCadVersion {
        major,
        minor,
        patch,
        full_version: format!("{major}.{minor}.{patch}"),
    }
}

/// Plans `library` for one placed footprint `reference` on a KiCad of
/// `version`.
pub(super) fn plan_on(
    version: &copperpour_ipc::IpcKiCadVersion,
    library_id: &str,
    source: &str,
) -> UpdatePlan {
    let (nickname, entry) = library_id.split_once(':').unwrap();
    let (_temp, board) = library_project(nickname, entry, source);
    plan_updates(
        &board,
        &[plan_item("U1", Some(library_id), "kiid-1")],
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        version,
    )
}

/// U1 (the DFN-14), U2 (a DIP-8) and U3 (a DIP-8 on the back, turned
/// 90°) as KiCad 10.0.8 reported them over IPC (#283). Provenance is in
/// `issue_283_ipc.README.md`.
pub(super) const ISSUE_283_CAPTURES: [(&str, &[u8]); 3] = [
    (
        "U1",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_283_u1.ipc.bin"),
    ),
    (
        "U2",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_283_u2.ipc.bin"),
    ),
    (
        "U3",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_283_u3.ipc.bin"),
    ),
];

pub(super) const ISSUE_283_LIBRARIES: [(&str, &str, &str); 2] = [
    (
        "Package_DFN_QFN",
        "DFN-14-1EP_3x4.5mm_P0.65mm_EP1.65x4.25mm_ThermalVias",
        ISSUE_283_DFN14,
    ),
    ("Package_DIP", "DIP-8_W7.62mm", ISSUE_283_DIP8),
];

pub(super) fn issue_283_capture(reference: &str) -> kiapi::board::types::FootprintInstance {
    let (_, bytes) = ISSUE_283_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == reference)
        .unwrap();
    kiapi::board::types::FootprintInstance::decode(*bytes).unwrap()
}

/// KiCad's report of `reference`, the update `source` builds for it, and
/// the domains the plan reports.
pub(super) fn issue_283_refresh(
    reference: &str,
    source: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    let current = issue_283_capture(reference);
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let library_id = format!("{}:{}", id.library_nickname, id.entry_name);
    let library = parse_library_footprint(&library_id, source).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (current, updated, prepared.changed_domains)
}

/// KiCad 10.0.8's stock `MountingHole.pretty/
/// MountingHole_2.2mm_M2_DIN965_Pad.kicad_mod`, unchanged:
/// `(zone_connect 2)` on its one round plated pad.
pub(super) const ISSUE_300_MOUNTING_HOLE: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_300_mountinghole_m2_pad_kicad10.kicad_mod"
);

/// KiCad 10.0.8's stock `Package_SON.pretty/
/// WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias.kicad_mod`, unchanged:
/// `(zone_connect 2)` on its two exposed-pad SMD parts, beside
/// `(property pad_prop_heatsink)`.
pub(super) const ISSUE_300_WSON6: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
);

/// KiCad 10.0.8's stock `Button_Switch_THT.pretty/
/// SW_TH_Tactile_Omron_B3F-100x.kicad_mod`, unchanged:
/// `(thermal_bridge_angle 90)` on a round pad, which defaults to 45°.
pub(super) const ISSUE_300_OMRON: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
);

/// KiCad 10.0.8's stock `Jumper.pretty/Jumper_Harwin_S1621_P10.9mm.kicad_mod`,
/// unchanged: `(thermal_bridge_angle 45)` on its two rounded rectangles,
/// which default to 90°.
pub(super) const ISSUE_300_HARWIN: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_300_harwin_s1621_kicad10.kicad_mod"
);

/// KiCad 10.0.8's stock `Package_DFN_QFN.pretty/
/// Texas_RGY_R-PVQFN-N20_EP2.05x3.05mm.kicad_mod`, unchanged:
/// `(zone_connect 2)` and `(thermal_bridge_angle 45)` on its exposed pad.
pub(super) const ISSUE_300_TEXAS_RGY: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/issue_300_texas_rgy_kicad10.kicad_mod"
);

/// The footprints refresh reads whole (U1 to U5), then the three it reads
/// only pad by pad here (U6 to U8), as (nickname, entry, source).
pub(super) const ISSUE_300_LIBRARIES: [(&str, &str, &str); 8] = [
    (
        "MountingHole",
        "MountingHole_2.2mm_M2_DIN965_Pad",
        ISSUE_300_MOUNTING_HOLE,
    ),
    (
        "Package_SON",
        "WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias",
        ISSUE_300_WSON6,
    ),
    (
        "Button_Switch_THT",
        "SW_TH_Tactile_Omron_B3F-100x",
        ISSUE_300_OMRON,
    ),
    ("Jumper", "Jumper_Harwin_S1621_P10.9mm", ISSUE_300_HARWIN),
    (
        "Package_DFN_QFN",
        "Texas_RGY_R-PVQFN-N20_EP2.05x3.05mm",
        ISSUE_300_TEXAS_RGY,
    ),
    // `(zone_connect 0)` on rectangles.
    (
        "Package_DFN_QFN",
        "PQFN-8-EP_6x5mm_P1.27mm_Generic",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
        ),
    ),
    // `(zone_connect 0)`, and `(zone_connect 1)` on a round pad.
    (
        "Package_DFN_QFN",
        "Texas_B3QFN-14-1EP_5x5.5mm_P0.65mm_ThermalVia",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_b3qfn14_thermalvia_kicad10.kicad_mod"
        ),
    ),
    // `(thermal_bridge_width 0.5)`, the stock library's only one.
    (
        "RF_Antenna",
        "Antenova_SR4G013_GPS",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_antenova_sr4g013_kicad10.kicad_mod"
        ),
    ),
];

/// U1 to U8 as KiCad 10.0.8 reported them over IPC (#300), in the order
/// of `ISSUE_300_LIBRARIES`. Provenance is in `issue_300_ipc.README.md`.
pub(super) const ISSUE_300_CAPTURES: [(&str, &[u8]); 8] = [
    (
        "U1",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u1.ipc.bin"),
    ),
    (
        "U2",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin"),
    ),
    (
        "U3",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u3.ipc.bin"),
    ),
    (
        "U4",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u4.ipc.bin"),
    ),
    (
        "U5",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u5.ipc.bin"),
    ),
    (
        "U6",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u6.ipc.bin"),
    ),
    (
        "U7",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u7.ipc.bin"),
    ),
    (
        "U8",
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u8.ipc.bin"),
    ),
];

pub(super) fn issue_300_capture(reference: &str) -> kiapi::board::types::FootprintInstance {
    let (_, bytes) = ISSUE_300_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == reference)
        .unwrap();
    kiapi::board::types::FootprintInstance::decode(*bytes).unwrap()
}

/// `current`, the update `source` builds for it, and the domains the plan
/// reports.
pub(super) fn issue_300_refresh_of(
    current: kiapi::board::types::FootprintInstance,
    source: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let library_id = format!("{}:{}", id.library_nickname, id.entry_name);
    let library = parse_library_footprint(&library_id, source).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (current, updated, prepared.changed_domains)
}

pub(super) fn decode_captured_footprint(bytes: &[u8]) -> kiapi::board::types::FootprintInstance {
    kiapi::board::types::FootprintInstance::decode(bytes).expect("captured footprint decodes")
}

#[test]
fn kicad11_fields_survive_refresh_or_refuse_rebuild() {
    let library = parse_library_footprint("Test:Socket", INNER_PAD_R0402).unwrap();

    // 1. height, exclude_from_simulation (instance and definition), pad
    // custom_properties, and sim_electrical_type survive refresh.
    let mut current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    current.attributes.as_mut().unwrap().exclude_from_simulation = true;
    let def = current.definition.as_mut().unwrap();
    def.height = Some(kiapi::common::types::Distance {
        value_nm: 3_500_000,
    });
    def.attributes = Some(kiapi::board::types::FootprintAttributes {
        exclude_from_simulation: true,
        ..Default::default()
    });
    for item in &mut def.items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if pad.number == "1" {
                pad.custom_properties = vec![kiapi::common::types::CustomProperty {
                    key: "Vendor".into(),
                    value: "Acme".into(),
                }];
                pad.sim_electrical_type =
                    kiapi::board::types::PadSimElectricalType::PsetSource as i32;
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
    }
    let four_layers = || CopperStack::new(4).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    assert!(updated.attributes.as_ref().unwrap().exclude_from_simulation);
    assert!(
        updated
            .definition
            .as_ref()
            .unwrap()
            .attributes
            .as_ref()
            .unwrap()
            .exclude_from_simulation
    );
    assert_eq!(
        updated
            .definition
            .as_ref()
            .unwrap()
            .height
            .unwrap()
            .value_nm,
        3_500_000
    );
    let pad1 = decoded_pads(&updated)
        .into_iter()
        .find(|p| p.number == "1")
        .unwrap();
    assert_eq!(pad1.custom_properties.len(), 1);
    assert_eq!(pad1.custom_properties[0].key, "Vendor");
    assert_eq!(
        pad1.sim_electrical_type,
        kiapi::board::types::PadSimElectricalType::PsetSource as i32
    );

    // 2. When fabrication attributes are reset, exclude_from_simulation resets too.
    let reset = build_updated_instance(
        &current,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets {
            fabrication_attributes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let reset_fp =
        kiapi::board::types::FootprintInstance::decode(reset.item.value.as_slice()).unwrap();
    assert!(!reset_fp.attributes.unwrap().exclude_from_simulation);
    assert!(
        !reset_fp
            .definition
            .as_ref()
            .unwrap()
            .attributes
            .as_ref()
            .is_some_and(|attrs| attrs.exclude_from_simulation)
    );

    // 3. Removing a pad that holds KiCad 11 custom properties refuses.
    let mut single_pad_lib = library.clone();
    let idx = single_pad_lib
        .pads
        .iter()
        .position(|p| p.number == "1")
        .expect("INNER_PAD_R0402 has pad 1");
    single_pad_lib.pads.remove(idx);
    single_pad_lib.pad_properties.remove(idx);
    single_pad_lib.pad_zones.remove(idx);
    single_pad_lib.pad_margins.remove(idx);
    // Clear pad 1's net so removal hits the KiCad 11 metadata refusal instead
    // of the earlier connected-pad net refusal.
    let mut unconnected = current.clone();
    for item in &mut unconnected.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if pad.number == "1" {
                pad.net = None;
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
    }
    let err = build_updated_instance(
        &unconnected,
        &single_pad_lib,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse removing pad with KiCad 11 data");
    assert!(
        err.to_string()
            .contains("library update removes pad 1, which holds KiCad 11 data"),
        "{err}"
    );

    // 4. Placed graphics with KiCad 11 custom_properties or start_ending refuse.
    let mut with_custom_prop = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut graphic = builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0);
    graphic.custom_properties = vec![kiapi::common::types::CustomProperty {
        key: "Note".into(),
        value: "keep".into(),
    }];
    with_custom_prop
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(
            &graphic,
            "kiapi.board.types.BoardGraphicShape",
        ));
    let err = build_updated_instance(
        &with_custom_prop,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse graphic with KiCad 11 custom properties");
    assert!(err.to_string().contains("KiCad 11 graphic data"), "{err}");

    let mut with_ending = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut ending_graphic = builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0);
    ending_graphic.shape.as_mut().unwrap().start_ending = Some(kiapi::common::types::LineEnding {
        style: kiapi::common::types::LineEndingStyle::LesArrow as i32,
        ..Default::default()
    });
    with_ending
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(
            &ending_graphic,
            "kiapi.board.types.BoardGraphicShape",
        ));
    let err = build_updated_instance(
        &with_ending,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse graphic with KiCad 11 line ending");
    assert!(err.to_string().contains("KiCad 11 graphic data"), "{err}");

    // 5. Nested custom-shape pad options, Body3D, and Field custom properties refuse.
    let mut with_custom_pad = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut custom_shape = builders::board_segment("F.Cu", 0.12, 0.0, 0.0, 1.0, 0.0);
    custom_shape.pad_custom_shape_options =
        Some(kiapi::board::types::PadCustomShapeOptions::default());
    for item in &mut with_custom_pad.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if pad.number == "1" {
                pad.pad_stack
                    .get_or_insert_with(Default::default)
                    .copper_layers
                    .push(kiapi::board::types::PadStackLayer {
                        custom_shapes: vec![custom_shape],
                        ..Default::default()
                    });
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
                break;
            }
        }
    }
    let err = build_updated_instance(
        &with_custom_pad,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse pad custom_shape with KiCad 11 options");
    assert!(
        err.to_string().contains("KiCad 11 custom-shape data"),
        "{err}"
    );

    let mut with_body = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    with_body
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(
            &kiapi::board::types::Body3D::default(),
            "kiapi.board.types.Body3D",
        ));
    let err = build_updated_instance(
        &with_body,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse Body3D child");
    assert!(err.to_string().contains("Body3D"), "{err}");

    let mut with_field = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut custom_field = field("Note", "abc", 0.0, 0.0, false);
    custom_field.text.as_mut().unwrap().custom_properties =
        vec![kiapi::common::types::CustomProperty {
            key: "k".into(),
            value: "v".into(),
        }];
    with_field
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(&custom_field, "kiapi.board.types.Field"));
    let err = build_updated_instance(
        &with_field,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse Field with nested BoardText custom_properties");
    assert!(
        err.to_string().contains("KiCad 11 field custom properties"),
        "{err}"
    );

    let prop = vec![kiapi::common::types::CustomProperty {
        key: "k".into(),
        value: "v".into(),
    }];
    let child_cases = [
        (
            builders::pack_any(
                &kiapi::board::types::BoardText {
                    custom_properties: prop.clone(),
                    ..Default::default()
                },
                "kiapi.board.types.BoardText",
            ),
            "KiCad 11 text custom properties",
        ),
        (
            builders::pack_any(
                &kiapi::board::types::BoardTextBox {
                    custom_properties: prop.clone(),
                    ..Default::default()
                },
                "kiapi.board.types.BoardTextBox",
            ),
            "KiCad 11 text-box custom properties",
        ),
        (
            builders::pack_any(
                &kiapi::board::types::ReferencePoint {
                    custom_properties: prop.clone(),
                    ..Default::default()
                },
                "kiapi.board.types.ReferencePoint",
            ),
            "KiCad 11 reference-point custom properties",
        ),
        (
            builders::pack_any(
                &kiapi::board::types::Zone {
                    custom_properties: prop,
                    ..Default::default()
                },
                "kiapi.board.types.Zone",
            ),
            "KiCad 11 zone custom properties",
        ),
    ];
    for (child, expected) in child_cases {
        let mut with_child = current_instance(kiapi::board::types::BoardLayer::BlFCu);
        with_child.definition.as_mut().unwrap().items.push(child);
        let err = build_updated_instance(
            &with_child,
            &library,
            four_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .expect_err("must refuse child with KiCad 11 custom_properties");
        assert!(err.to_string().contains(expected), "{err}");
    }

    // 6. Duplicate pads sharing a number with default vs non-default KiCad 11 values refuse.
    let mut dup_role = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut extra_pad = decoded_pads(&dup_role)
        .into_iter()
        .find(|p| p.number == "1")
        .unwrap();
    extra_pad.id = Some(kiapi::common::types::Kiid {
        value: "dup-pad-1".into(),
    });
    extra_pad.sim_electrical_type = kiapi::board::types::PadSimElectricalType::PsetNone as i32;
    for item in &mut dup_role.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if pad.number == "1" {
                pad.sim_electrical_type =
                    kiapi::board::types::PadSimElectricalType::PsetSource as i32;
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
                break;
            }
        }
    }
    dup_role
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(&extra_pad, "kiapi.board.types.Pad"));
    let err = build_updated_instance(
        &dup_role,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse [PSET_SOURCE, PSET_NONE] duplicate pads");
    assert!(
        err.to_string()
            .contains("conflicting KiCad 11 simulation roles"),
        "{err}"
    );

    let mut dup_props = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let mut extra_pad2 = decoded_pads(&dup_props)
        .into_iter()
        .find(|p| p.number == "1")
        .unwrap();
    extra_pad2.id = Some(kiapi::common::types::Kiid {
        value: "dup-pad-2".into(),
    });
    extra_pad2.custom_properties = vec![];
    for item in &mut dup_props.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            if pad.number == "1" {
                pad.custom_properties = vec![kiapi::common::types::CustomProperty {
                    key: "Vendor".into(),
                    value: "Acme".into(),
                }];
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
                break;
            }
        }
    }
    dup_props
        .definition
        .as_mut()
        .unwrap()
        .items
        .push(builders::pack_any(&extra_pad2, "kiapi.board.types.Pad"));
    let err = build_updated_instance(
        &dup_props,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .expect_err("must refuse [non-empty, empty] custom_properties duplicate pads");
    assert!(
        err.to_string()
            .contains("conflicting KiCad 11 custom properties"),
        "{err}"
    );
}
