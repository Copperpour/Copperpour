//! Issue #23 regression tests: footprint moves must carry the children along.
//!
//! KiCAD serializes a FootprintInstance's pads/graphics/fields in ABSOLUTE
//! board coordinates and re-creates them verbatim from an UpdateItems message.
//! These tests stand up a mock KiCAD (same NNG rep0 approach as
//! mock_server_test.rs) serving a footprint at (100,100) and assert that
//! move/rotate requests arrive with every child transformed, not just the
//! anchor.

use copperpour_ipc::builders;
use copperpour_ipc::gen::kiapi;
use copperpour_ipc::types::{
    IpcFootprint3DModel, IpcFootprint3DModelEdit, IpcFootprint3DModelEditOutcome, IpcVector3,
};
use copperpour_ipc::KiCadIpcClient;
use prost::Message;
use std::sync::{Arc, Mutex};

mod mock_kicad;
use mock_kicad::{spawn_mock, MockKicad};

fn ok_response() -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message: None,
    }
}

fn reply_with(inner: prost_types::Any) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        message: Some(inner),
        ..ok_response()
    }
}

fn error_response(message: &str) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
            error_message: message.to_string(),
        }),
        header: None,
        message: None,
    }
}

fn mk_field(name: &str, text: &str, x_mm: f64, y_mm: f64) -> kiapi::board::types::Field {
    kiapi::board::types::Field {
        name: name.to_string(),
        text: Some(kiapi::board::types::BoardText {
            text: Some(kiapi::common::types::Text {
                text: text.to_string(),
                position: Some(builders::vec2(x_mm, y_mm)),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn mk_pad(x_mm: f64, y_mm: f64) -> prost_types::Any {
    builders::pack_any(
        &kiapi::board::types::Pad {
            position: Some(builders::vec2(x_mm, y_mm)),
            pad_stack: Some(kiapi::board::types::PadStack {
                angle: Some(kiapi::common::types::Angle { value_degrees: 0.0 }),
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    )
}

fn mk_model(filename: &str) -> prost_types::Any {
    builders::pack_any(
        &kiapi::board::types::Footprint3DModel {
            filename: filename.to_string(),
            scale: Some(kiapi::common::types::Vector3D {
                x_nm: 1.0,
                y_nm: 1.0,
                z_nm: 1.0,
            }),
            rotation: Some(Default::default()),
            offset: Some(Default::default()),
            visible: true,
            opacity: 1.0,
        },
        "kiapi.board.types.Footprint3DModel",
    )
}

/// An R1 footprint anchored at (100,100) with two pads, a silk segment, and
/// a reference field, all in absolute board coordinates like KiCAD sends.
fn mk_footprint_r1() -> kiapi::board::types::FootprintInstance {
    kiapi::board::types::FootprintInstance {
        id: Some(kiapi::common::types::Kiid {
            value: "r1-kiid".to_string(),
        }),
        position: Some(builders::vec2(100.0, 100.0)),
        orientation: Some(kiapi::common::types::Angle { value_degrees: 0.0 }),
        reference_field: Some(mk_field("Reference", "R1", 100.0, 98.0)),
        definition: Some(kiapi::board::types::Footprint {
            items: vec![
                mk_pad(99.0, 100.0),
                mk_pad(101.0, 100.0),
                builders::pack_any(
                    &builders::board_segment("F.SilkS", 0.12, 99.5, 99.0, 100.5, 99.0),
                    "kiapi.board.types.BoardGraphicShape",
                ),
                mk_model("original.step"),
            ],
            ..Default::default()
        }),
        ..Default::default()
    }
}

type CapturedUpdate = Arc<Mutex<Option<kiapi::common::commands::UpdateItems>>>;

#[derive(Clone, Copy)]
enum UpdateBehavior {
    Apply,
    Reject,
    Ignore,
}

/// Mock KiCAD serving `fp` for GetItems and recording the UpdateItems it
/// receives.
fn spawn_footprint_mock(fp: kiapi::board::types::FootprintInstance) -> (MockKicad, CapturedUpdate) {
    spawn_footprints_mock(vec![fp])
}

fn spawn_footprints_mock(
    footprints: Vec<kiapi::board::types::FootprintInstance>,
) -> (MockKicad, CapturedUpdate) {
    spawn_footprints_mock_with_behavior(footprints, UpdateBehavior::Apply)
}

fn spawn_footprints_mock_with_behavior(
    footprints: Vec<kiapi::board::types::FootprintInstance>,
    behavior: UpdateBehavior,
) -> (MockKicad, CapturedUpdate) {
    let captured: CapturedUpdate = Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();
    let current = Arc::new(Mutex::new(footprints));
    let current_in_mock = current.clone();

    let mock = spawn_mock(move |req| {
        let msg = req.message.expect("request must pack a command");
        if msg.type_url.ends_with("GetOpenDocuments") {
            let resp = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![kiapi::common::types::DocumentSpecifier {
                    r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                    project: Some(kiapi::common::types::ProjectSpecifier {
                        name: "konnect-mock".to_string(),
                        path: mock_project_dir().to_string(),
                    }),
                    identifier: Some(
                        kiapi::common::types::document_specifier::Identifier::BoardFilename(
                            "test.kicad_pcb".to_string(),
                        ),
                    ),
                }],
            };
            Some(reply_with(builders::pack_any(
                &resp,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )))
        } else if msg.type_url.ends_with("GetItems") {
            let resp = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: current_in_mock
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|footprint| {
                        builders::pack_any(footprint, "kiapi.board.types.FootprintInstance")
                    })
                    .collect(),
            };
            Some(reply_with(builders::pack_any(
                &resp,
                "kiapi.common.commands.GetItemsResponse",
            )))
        } else if msg.type_url.ends_with("BeginCommit") {
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "placement-commit".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            )))
        } else if msg.type_url.ends_with("EndCommit") {
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )))
        } else if msg.type_url.ends_with("UpdateItems") {
            let update =
                kiapi::common::commands::UpdateItems::decode(msg.value.as_slice()).unwrap();
            *captured_in_mock.lock().unwrap() = Some(update.clone());
            if matches!(behavior, UpdateBehavior::Reject) {
                return Some(error_response("mock rejected parent-footprint update"));
            }
            let updated_items = update
                .items
                .iter()
                .cloned()
                .map(|item| kiapi::common::commands::ItemUpdateResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                        error_message: String::new(),
                    }),
                    item: Some(item),
                })
                .collect();
            if matches!(behavior, UpdateBehavior::Apply) {
                // Keep the mock stateful: a later GetItems must observe what
                // UpdateItems wrote (the pad-readback test relies on it), and
                // a batch update replaces every matching footprint.
                let mut held = current_in_mock.lock().unwrap();
                for item in &update.items {
                    let incoming =
                        kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                            .unwrap();
                    let reference = mock_reference(&incoming);
                    if let Some(slot) = held
                        .iter_mut()
                        .find(|existing| mock_reference(existing) == reference)
                    {
                        *slot = incoming;
                    }
                }
            }
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items,
                },
                "kiapi.common.commands.UpdateItemsResponse",
            )))
        } else {
            Some(ok_response())
        }
    });

    (mock, captured)
}

fn mock_reference(fp: &kiapi::board::types::FootprintInstance) -> String {
    fp.reference_field
        .as_ref()
        .and_then(|field| field.text.as_ref())
        .and_then(|board_text| board_text.text.as_ref())
        .map(|text| text.text.clone())
        .unwrap_or_default()
}

fn pad_positions_mm(fp: &kiapi::board::types::FootprintInstance) -> Vec<(f64, f64)> {
    fp.definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|i| i.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|i| {
            let pad = kiapi::board::types::Pad::decode(i.value.as_slice()).unwrap();
            let p = pad.position.unwrap();
            (builders::nm_to_mm(p.x_nm), builders::nm_to_mm(p.y_nm))
        })
        .collect()
}

#[test]
fn move_footprint_translates_pads_graphics_and_fields() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);

    client.move_footprint("R1", 50.0, 50.0).unwrap();

    let update = captured.lock().unwrap().take().expect("UpdateItems sent");
    assert_eq!(update.items.len(), 1);
    let sent =
        kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice()).unwrap();

    // Anchor moved.
    let pos = sent.position.unwrap();
    assert_eq!(builders::nm_to_mm(pos.x_nm), 50.0);
    assert_eq!(builders::nm_to_mm(pos.y_nm), 50.0);

    // The pads moved WITH it: this is the issue #23 regression check.
    assert_eq!(pad_positions_mm(&sent), vec![(49.0, 50.0), (51.0, 50.0)]);

    // Silkscreen segment translated too.
    let silk = sent
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find(|i| i.type_url.ends_with("BoardGraphicShape"))
        .unwrap();
    let shape = kiapi::board::types::BoardGraphicShape::decode(silk.value.as_slice()).unwrap();
    match shape.shape.unwrap().geometry.unwrap() {
        kiapi::common::types::graphic_shape::Geometry::Segment(s) => {
            assert_eq!(builders::nm_to_mm(s.start.unwrap().x_nm), 49.5);
            assert_eq!(builders::nm_to_mm(s.start.unwrap().y_nm), 49.0);
            assert_eq!(builders::nm_to_mm(s.end.unwrap().x_nm), 50.5);
        }
        other => panic!("expected segment, got {other:?}"),
    }

    // Reference text follows the footprint.
    let ref_pos = sent
        .reference_field
        .unwrap()
        .text
        .unwrap()
        .text
        .unwrap()
        .position
        .unwrap();
    assert_eq!(builders::nm_to_mm(ref_pos.x_nm), 50.0);
    assert_eq!(builders::nm_to_mm(ref_pos.y_nm), 48.0);
}

/// A filled polygon as KiCad 10.0.8 sends one it loaded from a file
/// (`PackPolyLine`): every point, `closed` set.
fn closed_polygon(points: &[(f64, f64)]) -> kiapi::board::types::BoardGraphicShape {
    let mut shape = builders::board_polygon("F.SilkS", 0.12, true, &[points.to_vec()]);
    if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape
        .shape
        .as_mut()
        .and_then(|shape| shape.geometry.as_mut())
    {
        set.polygons[0].outline.as_mut().unwrap().closed = true;
    }
    shape
}

/// The `closed` flag and points (mm) of each polygon graphic in `fp`, in order.
fn polygon_outlines(fp: &kiapi::board::types::FootprintInstance) -> Vec<(bool, Vec<(f64, f64)>)> {
    fp.definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| builders::any_is(item, "kiapi.board.types.BoardGraphicShape"))
        .filter_map(|item| {
            let shape =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).ok()?;
            match shape.shape?.geometry? {
                kiapi::common::types::graphic_shape::Geometry::Polygon(set) => {
                    let outline = set.polygons[0].outline.clone().unwrap();
                    let points = outline
                        .nodes
                        .iter()
                        .map(|node| match node.geometry {
                            Some(kiapi::common::types::poly_line_node::Geometry::Point(p)) => {
                                (builders::nm_to_mm(p.x_nm), builders::nm_to_mm(p.y_nm))
                            }
                            ref other => panic!("expected a point node, got {other:?}"),
                        })
                        .collect();
                    Some((outline.closed, points))
                }
                _ => None,
            }
        })
        .collect()
}

/// #1326: a live move resends the whole footprint. A polygon whose last point
/// repeats its first goes out open, so KiCad's `UnpackPolyLine` keeps that
/// point; a closed polygon without one stays closed.
#[test]
fn a_move_sends_a_repeated_closing_point_open_and_keeps_it() {
    let mut fp = mk_footprint_r1();
    let items = &mut fp.definition.as_mut().unwrap().items;
    items.push(builders::pack_any(
        &closed_polygon(&[(99.0, 99.0), (100.0, 99.0), (99.5, 98.0), (99.0, 99.0)]),
        "kiapi.board.types.BoardGraphicShape",
    ));
    items.push(builders::pack_any(
        &closed_polygon(&[(101.0, 101.0), (102.0, 101.0), (101.5, 102.0)]),
        "kiapi.board.types.BoardGraphicShape",
    ));
    let (mock, captured) = spawn_footprint_mock(fp);
    let client = KiCadIpcClient::new(&mock.url);

    client.move_footprint("R1", 50.0, 50.0).unwrap();

    let update = captured.lock().unwrap().take().expect("UpdateItems sent");
    let sent =
        kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice()).unwrap();
    assert_eq!(
        polygon_outlines(&sent),
        vec![
            (
                false,
                vec![(49.0, 49.0), (50.0, 49.0), (49.5, 48.0), (49.0, 49.0)]
            ),
            (true, vec![(51.0, 51.0), (52.0, 51.0), (51.5, 52.0)]),
        ]
    );
}

/// KiCad 10.0.8's own `GetItems` answer for the footprints of the #1326 board
/// (`copperpour-core/tests/fixtures/polygon_closing_kicad10/README.md`): the
/// stock LEM_LA25-NP as D1 at (100, 100) mm on the front and, flipped, as D2 at
/// (150, 100) mm on the back.
fn captured_polygon_closing_footprints() -> Vec<kiapi::board::types::FootprintInstance> {
    let bytes = include_bytes!(
        "../../copperpour-core/tests/fixtures/polygon_closing_kicad10/footprints.ipc.bin"
    );
    kiapi::common::commands::GetItemsResponse::decode(bytes.as_slice())
        .unwrap()
        .items
        .iter()
        .map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap())
        .collect()
}

/// #1326 on KiCad's own footprints: KiCad sent each silkscreen triangle closed with
/// its first point repeated, and a move sends it open with all four points.
#[test]
fn a_move_of_kicads_own_footprint_sends_its_repeated_closing_point_open() {
    for (reference, (x, y), (dx_nm, dy_nm)) in [
        ("D1", (90.0, 95.0), (-10_000_000, -5_000_000)),
        ("D2", (160.0, 110.0), (10_000_000, 10_000_000)),
    ] {
        let footprints = captured_polygon_closing_footprints();
        let held = footprints
            .iter()
            .find(|fp| {
                fp.reference_field
                    .as_ref()
                    .and_then(|field| field.text.as_ref())
                    .and_then(|text| text.text.as_ref())
                    .is_some_and(|text| text.text == reference)
            })
            .unwrap();
        let before = polygon_outlines(held);
        let [(closed, points)] = before.as_slice() else {
            panic!("{reference}: one polygon expected, got {before:?}")
        };
        assert!(closed, "{reference}: KiCad sent the triangle closed");
        assert_eq!(points.len(), 4, "{reference}: {points:?}");
        assert_eq!(points.first(), points.last(), "{reference}: {points:?}");
        let nm = |mm: f64| (mm * 1e6).round() as i64;
        let expected = vec![(
            false,
            points
                .iter()
                .map(|&(px, py)| {
                    (
                        builders::nm_to_mm(nm(px) + dx_nm),
                        builders::nm_to_mm(nm(py) + dy_nm),
                    )
                })
                .collect::<Vec<_>>(),
        )];
        let (mock, captured) = spawn_footprints_mock(footprints.clone());
        let client = KiCadIpcClient::new(&mock.url);

        client.move_footprint(reference, x, y).unwrap();

        let update = captured.lock().unwrap().take().expect("UpdateItems sent");
        let sent = kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice())
            .unwrap();
        assert_eq!(polygon_outlines(&sent), expected, "{reference}");
    }
}

#[test]
fn rotate_footprint_rotates_children_around_anchor() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);

    client.rotate_footprint("R1", 90.0).unwrap();

    let update = captured.lock().unwrap().take().expect("UpdateItems sent");
    let sent =
        kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice()).unwrap();

    assert_eq!(sent.orientation.unwrap().value_degrees, 90.0);

    // KiCAD-positive rotation is counterclockwise on screen (Y axis down):
    // pad at (99,100) rotates to (100,101); pad at (101,100) to (100,99).
    assert_eq!(pad_positions_mm(&sent), vec![(100.0, 101.0), (100.0, 99.0)]);

    // Pad orientations pick up the rotation delta.
    let pad = kiapi::board::types::Pad::decode(
        sent.definition.as_ref().unwrap().items[0].value.as_slice(),
    )
    .unwrap();
    assert_eq!(pad.pad_stack.unwrap().angle.unwrap().value_degrees, 90.0);
}

#[test]
fn footprint_pad_readback_observes_the_updated_live_state_after_a_move() {
    let (mock, _) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);

    client.move_footprint("R1", 50.0, 50.0).unwrap();
    let document = client
        .find_open_board(&std::path::PathBuf::from(mock_project_dir()).join("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");
    let pads = client
        .get_footprint_pads_in(document, "R1")
        .expect("pad read")
        .expect("R1 is on the board");

    assert_eq!(
        pads.iter().map(|pad| (pad.x, pad.y)).collect::<Vec<_>>(),
        vec![(49.0, 50.0), (51.0, 50.0)]
    );
}

#[test]
fn placement_batch_moves_and_rotates_multiple_footprints_in_one_update() {
    let r1 = mk_footprint_r1();
    let mut r2 = mk_footprint_r1();
    copperpour_ipc::transform::transform_footprint_children(
        &mut r2,
        &copperpour_ipc::transform::Xform::Translate {
            dx_nm: 100_000_000,
            dy_nm: 0,
        },
    )
    .unwrap();
    r2.position = Some(builders::vec2(200.0, 100.0));
    r2.reference_field
        .as_mut()
        .unwrap()
        .text
        .as_mut()
        .unwrap()
        .text
        .as_mut()
        .unwrap()
        .text = "R2".to_string();

    let (mock, captured) = spawn_footprints_mock(vec![r1, r2]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .set_footprint_placements(&[
            copperpour_ipc::types::IpcFootprintPlacement {
                reference: "R1".to_string(),
                x: 50.0,
                y: 50.0,
                rotation: 90.0,
            },
            copperpour_ipc::types::IpcFootprintPlacement {
                reference: "R2".to_string(),
                x: 250.0,
                y: 150.0,
                rotation: 180.0,
            },
        ])
        .unwrap();

    let update = captured.lock().unwrap().take().expect("UpdateItems sent");
    assert_eq!(
        update.items.len(),
        2,
        "one request must carry both footprints"
    );
    let sent: Vec<_> = update
        .items
        .iter()
        .map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap())
        .collect();
    let placements: Vec<_> = sent
        .iter()
        .map(|footprint| {
            let position = footprint.position.unwrap();
            (
                builders::nm_to_mm(position.x_nm),
                builders::nm_to_mm(position.y_nm),
                footprint.orientation.as_ref().unwrap().value_degrees,
            )
        })
        .collect();
    assert_eq!(placements, vec![(50.0, 50.0, 90.0), (250.0, 150.0, 180.0)]);
    assert_eq!(pad_positions_mm(&sent[0]), vec![(50.0, 51.0), (50.0, 49.0)]);
}

fn added_model() -> IpcFootprint3DModel {
    IpcFootprint3DModel {
        filename: "added.step".to_string(),
        offset_mm: IpcVector3 {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        },
        rotation_degrees: IpcVector3 {
            x: 10.0,
            y: 20.0,
            z: 30.0,
        },
        scale: IpcVector3 {
            x: 0.5,
            y: 1.5,
            z: 2.0,
        },
        visible: false,
        opacity: 0.4,
    }
}

fn model_document(client: &KiCadIpcClient) -> kiapi::common::types::DocumentSpecifier {
    client
        .find_open_board(&std::path::PathBuf::from(mock_project_dir()).join("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb")
}

#[test]
fn placed_model_append_updates_the_complete_parent_and_confirms_readback() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);
    let document = model_document(&client);
    let before = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap();
    let outcome = client
        .edit_footprint_3d_models_in(
            document,
            "R1",
            before.clone(),
            IpcFootprint3DModelEdit::Append {
                model: added_model(),
            },
        )
        .unwrap();
    let IpcFootprint3DModelEditOutcome::Applied { after, changed, .. } = outcome else {
        panic!("expected confirmed apply, got {outcome:?}");
    };
    assert!(changed);
    assert_eq!(after.models.len(), 2);
    assert_eq!(after.models[0], before.models[0]);
    assert_eq!(after.models[1], added_model());

    let update = captured.lock().unwrap().take().expect("UpdateItems sent");
    assert_eq!(update.items.len(), 1);
    let sent =
        kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice()).unwrap();
    let items = &sent.definition.unwrap().items;
    assert_eq!(
        items
            .iter()
            .filter(|item| item.type_url.ends_with("Footprint3DModel"))
            .count(),
        2
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| item.type_url.ends_with("Pad"))
            .count(),
        2,
        "unrelated nested footprint data must survive"
    );
}

#[test]
fn changed_precondition_returns_conflict_without_opening_a_commit() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);
    let document = model_document(&client);
    let mut stale = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap();
    stale.models[0].filename = "stale.step".to_string();
    let outcome = client
        .edit_footprint_3d_models_in(
            document,
            "R1",
            stale,
            IpcFootprint3DModelEdit::Append {
                model: added_model(),
            },
        )
        .unwrap();
    assert!(matches!(
        outcome,
        IpcFootprint3DModelEditOutcome::Conflict { .. }
    ));
    assert!(captured.lock().unwrap().is_none());
}

#[test]
fn rejected_update_is_an_error_when_readback_proves_no_change() {
    let (mock, _) =
        spawn_footprints_mock_with_behavior(vec![mk_footprint_r1()], UpdateBehavior::Reject);
    let client = KiCadIpcClient::new(&mock.url);
    let document = model_document(&client);
    let before = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap();
    let error = client
        .edit_footprint_3d_models_in(
            document,
            "R1",
            before,
            IpcFootprint3DModelEdit::Append {
                model: added_model(),
            },
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("fresh readback confirmed the footprint is unchanged"));
}

#[test]
fn accepted_update_without_matching_readback_is_uncertain() {
    let (mock, _) =
        spawn_footprints_mock_with_behavior(vec![mk_footprint_r1()], UpdateBehavior::Ignore);
    let client = KiCadIpcClient::new(&mock.url);
    let document = model_document(&client);
    let before = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap();
    let outcome = client
        .edit_footprint_3d_models_in(
            document,
            "R1",
            before,
            IpcFootprint3DModelEdit::Append {
                model: added_model(),
            },
        )
        .unwrap();
    assert!(matches!(
        outcome,
        IpcFootprint3DModelEditOutcome::Uncertain { .. }
    ));
}

#[test]
fn accepted_move_with_stale_anchor_is_uncertain() {
    let (mock, captured) =
        spawn_footprints_mock_with_behavior(vec![mk_footprint_r1()], UpdateBehavior::Ignore);
    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .move_footprint_verified_in(model_document(&client), "R1", 50.0, 50.0)
        .unwrap_err();
    assert!(captured.lock().unwrap().is_some());
    let unknown = error
        .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
        .unwrap();
    assert!(
        unknown.reason.contains("r1-kiid")
            && unknown.reason.contains("unexpected footprint position"),
        "{unknown}"
    );
}

fn placement(reference: &str) -> copperpour_ipc::types::IpcFootprintPlacement {
    copperpour_ipc::types::IpcFootprintPlacement {
        reference: reference.to_string(),
        x: 50.0,
        y: 50.0,
        rotation: 0.0,
    }
}

/// The refusal Copperpour typed for `error`, as a caller classifies it.
fn preflight_cause(error: anyhow::Error) -> copperpour_ipc::PreflightCause {
    match copperpour_ipc::IpcFailure::from_error(error) {
        copperpour_ipc::IpcFailure::Preflight(refusal) => {
            assert!(
                !refusal.reason.contains("KiCad batch failed"),
                "{}",
                refusal.reason
            );
            refusal.cause
        }
        other => panic!("expected Copperpour's own refusal, got {other:?}"),
    }
}

/// A reference the board does not hold, or holds twice, is refused by the
/// batch itself inside its commit, before `UpdateItems`, as Copperpour's own
/// refusal (#240). The served tools refuse both in the copper check first;
/// this guards the batch when the board changes between the two reads.
#[test]
fn placement_batch_refuses_a_reference_missing_or_held_twice_before_any_update() {
    let (mock, captured) = spawn_footprints_mock(vec![mk_footprint_r1()]);
    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .set_footprint_placements(&[placement("R1"), placement("R9")])
        .unwrap_err();
    assert_eq!(
        preflight_cause(error),
        copperpour_ipc::PreflightCause::MissingReferences {
            references: vec!["R9".to_string()]
        }
    );
    assert!(captured.lock().unwrap().is_none(), "UpdateItems was sent");

    let (mock, captured) = spawn_footprints_mock(vec![mk_footprint_r1(), mk_footprint_r1()]);
    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .set_footprint_placements(&[placement("R1")])
        .unwrap_err();
    assert_eq!(
        preflight_cause(error),
        copperpour_ipc::PreflightCause::DuplicateReference {
            reference: "R1".to_string()
        }
    );
    assert!(captured.lock().unwrap().is_none(), "UpdateItems was sent");
}

#[test]
fn move_and_rotate_refuse_a_missing_reference_before_any_update() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);
    let missing = || copperpour_ipc::PreflightCause::MissingReferences {
        references: vec!["R9".to_string()],
    };
    assert_eq!(
        preflight_cause(client.move_footprint("R9", 1.0, 2.0).unwrap_err()),
        missing()
    );
    assert_eq!(
        preflight_cause(client.rotate_footprint("R9", 90.0).unwrap_err()),
        missing()
    );
    assert!(captured.lock().unwrap().is_none(), "UpdateItems was sent");
}

#[test]
fn model_target_must_be_present_and_unique() {
    let (missing_mock, _) = spawn_footprints_mock(vec![]);
    let missing_client = KiCadIpcClient::new(&missing_mock.url);
    let missing_document = model_document(&missing_client);
    let missing = missing_client
        .footprint_3d_model_snapshot_in(missing_document, "R1")
        .unwrap_err();
    assert!(matches!(
        missing.downcast_ref::<copperpour_ipc::client::FootprintTargetError>(),
        Some(copperpour_ipc::client::FootprintTargetError::Missing { .. })
    ));

    let (ambiguous_mock, _) = spawn_footprints_mock(vec![mk_footprint_r1(), mk_footprint_r1()]);
    let ambiguous_client = KiCadIpcClient::new(&ambiguous_mock.url);
    let ambiguous_document = model_document(&ambiguous_client);
    let ambiguous = ambiguous_client
        .footprint_3d_model_snapshot_in(ambiguous_document, "R1")
        .unwrap_err();
    assert!(matches!(
        ambiguous.downcast_ref::<copperpour_ipc::client::FootprintTargetError>(),
        Some(copperpour_ipc::client::FootprintTargetError::Ambiguous { matches: 2, .. })
    ));
}

#[test]
fn out_of_range_model_index_is_refused_before_update() {
    let (mock, captured) = spawn_footprint_mock(mk_footprint_r1());
    let client = KiCadIpcClient::new(&mock.url);
    let document = model_document(&client);
    let before = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap();
    let error = client
        .edit_footprint_3d_models_in(
            document,
            "R1",
            before,
            IpcFootprint3DModelEdit::Remove { index: 3 },
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("out of range"));
    assert!(captured.lock().unwrap().is_none());
}

/// Absolute on the platform running the test — a POSIX-rooted path is not
/// absolute on Windows, and only an absolute project directory can place the
/// bare board filename KiCad sends.
fn mock_project_dir() -> &'static str {
    if cfg!(windows) {
        r"C:\konnect-mock-project"
    } else {
        "/konnect-mock-project"
    }
}
