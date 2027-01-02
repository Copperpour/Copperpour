//! Fields only KiCad 11 has survive a live update, or stop it (#1899).
//!
//! `fixtures/kicad11_only_fields.README.md` and
//! `fixtures/negative_zero_model.README.md` describe the boards and KiCad
//! 11.0.0-rc1's `GetItems` answers for them, which these tests replay. The
//! capture of `fixtures/extruded_body_kicad11.README.md` is written here and
//! replayed in `copperpour-core`.

use crate::mock_kicad::{MockKicad, doc_for, ok_response, reply_with, spawn_mock};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{KiCadIpcClient, PreflightRefusal, builders};
use kiapi::board::types as board;
use kiapi::common::commands;
use kiapi::common::types::KiCadObjectType;
use prost::Message;
use std::sync::{Arc, Mutex};

const BOARD: &str = "kicad11_only_fields.kicad_pcb";
const TYPES: [KiCadObjectType; 6] = [
    KiCadObjectType::KotPcbShape,
    KiCadObjectType::KotPcbFootprint,
    KiCadObjectType::KotPcbTrace,
    KiCadObjectType::KotPcbText,
    KiCadObjectType::KotPcbTextbox,
    KiCadObjectType::KotPcbZone,
];

fn captured() -> Vec<prost_types::Any> {
    decode_capture(include_bytes!("../fixtures/kicad11_only_fields.ipc.bin"))
}

fn decode_capture(bytes: &[u8]) -> Vec<prost_types::Any> {
    commands::GetItemsResponse::decode(bytes).unwrap().items
}

fn capture_items(items: &[prost_types::Any], fixture: &str) {
    let response = commands::GetItemsResponse {
        header: None,
        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
        items: items.to_vec(),
    };
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    std::fs::write(path, response.encode_to_vec()).unwrap();
}

type Sent = Arc<Mutex<Vec<prost_types::Any>>>;

fn answer<M: Message>(message: &M, name: &str) -> kiapi::common::ApiResponse {
    reply_with(builders::pack_any(
        message,
        &format!("kiapi.common.commands.{name}"),
    ))
}

/// A KiCad holding `items` that records what `UpdateItems` sends.
fn kicad_holding(items: Vec<prost_types::Any>) -> (MockKicad, Sent) {
    let sent = Sent::default();
    let record = sent.clone();
    let mock = spawn_mock(move |request| {
        let command = request.message.expect("a command");
        let ok = kiapi::common::types::ItemRequestStatus::IrsOk as i32;
        let name = builders::any_type_name(&command);
        Some(match name.trim_start_matches("kiapi.common.commands.") {
            "GetItems" => answer(
                &commands::GetItemsResponse {
                    header: None,
                    status: ok,
                    items: items.clone(),
                },
                "GetItemsResponse",
            ),
            "UpdateItems" => {
                let update = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                let updated_items = update
                    .items
                    .iter()
                    .map(|_| commands::ItemUpdateResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: None,
                    })
                    .collect();
                record.lock().unwrap().extend(update.items);
                answer(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: ok,
                        updated_items,
                    },
                    "UpdateItemsResponse",
                )
            }
            "GetOpenDocuments" => answer(
                &commands::GetOpenDocumentsResponse {
                    documents: vec![doc_for(BOARD)],
                },
                "GetOpenDocumentsResponse",
            ),
            "SaveDocumentToString" => answer(
                &commands::SavedDocumentResponse {
                    document: Some(doc_for(BOARD)),
                    contents: "(kicad_pcb)".to_string(),
                },
                "SavedDocumentResponse",
            ),
            "BeginCommit" => answer(
                &commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "commit".to_string(),
                    }),
                },
                "BeginCommitResponse",
            ),
            "EndCommit" => answer(&commands::EndCommitResponse {}, "EndCommitResponse"),
            _ => ok_response(),
        })
    });
    (mock, sent)
}

/// `item` decoded with the vendored protocol, changed by `edit` and packed
/// again, as every live edit does.
fn edited<M: Message + Default>(
    item: &prost_types::Any,
    edit: impl Fn(&mut M),
) -> prost_types::Any {
    let mut message = M::decode(item.value.as_slice()).unwrap();
    edit(&mut message);
    builders::pack_any(&message, builders::any_type_name(item))
}

fn unchanged(item: &prost_types::Any) -> prost_types::Any {
    match builders::any_type_name(item) {
        "kiapi.board.types.FootprintInstance" => edited::<board::FootprintInstance>(item, |_| {}),
        "kiapi.board.types.BoardGraphicShape" => edited::<board::BoardGraphicShape>(item, |_| {}),
        "kiapi.board.types.Track" => edited::<board::Track>(item, |_| {}),
        "kiapi.board.types.BoardText" => edited::<board::BoardText>(item, |_| {}),
        "kiapi.board.types.BoardTextBox" => edited::<board::BoardTextBox>(item, |_| {}),
        "kiapi.board.types.Zone" => edited::<board::Zone>(item, |_| {}),
        other => panic!("the fixture has no {other}"),
    }
}

fn footprint(items: &[prost_types::Any], reference: &str) -> prost_types::Any {
    items
        .iter()
        .find(|item| {
            builders::any_is(item, "kiapi.board.types.FootprintInstance")
                && board::FootprintInstance::decode(item.value.as_slice())
                    .is_ok_and(|fp| builders::field_text(fp.reference_field.as_ref()) == reference)
        })
        .unwrap()
        .clone()
}

/// The bytes of a message in a fixed order: fields put back go to its end.
fn sorted(item: &prost_types::Any) -> Vec<u8> {
    let mut bytes = item.value.clone();
    bytes.sort_unstable();
    bytes
}

fn holds(item: &prost_types::Any, text: &str) -> bool {
    item.value
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

#[test]
fn every_item_type_decodes_and_round_trips_natively_under_kicad_11() {
    let held = captured();
    let (mock, sent) = kicad_holding(held.clone());
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();

    for item in &held {
        let update = unchanged(item);
        let name = builders::any_type_name(item);
        assert_eq!(
            sorted(&update),
            sorted(item),
            "{name} should decode natively under 11.0.0-rc1"
        );

        client
            .update_items_in(doc_for(BOARD), vec![update])
            .unwrap();

        let sent = sent.lock().unwrap().pop().unwrap();
        assert_eq!(sorted(&sent), sorted(item), "{name}");
    }
}

#[test]
fn a_moved_footprint_keeps_its_custom_property() {
    let held = captured();
    let (mock, sent) = kicad_holding(held);
    let client = KiCadIpcClient::new(&mock.url);

    client.move_footprint("R1", 50.0, 50.0).unwrap();

    let sent = sent.lock().unwrap().pop().expect("UpdateItems sent");
    assert!(holds(&sent, "Supplier"));
    let footprint = board::FootprintInstance::decode(sent.value.as_slice()).unwrap();
    assert_eq!(footprint.position.unwrap(), builders::vec2(50.0, 50.0));
}

#[test]
fn a_footprint_with_an_ellipse_is_not_moved() {
    let (mock, sent) = kicad_holding(captured());
    let client = KiCadIpcClient::new(&mock.url);

    let error = client.move_footprint("R2", 50.0, 50.0).unwrap_err();

    let refusal = PreflightRefusal::from_error(&error).expect("a refusal");
    assert!(
        refusal.reason.contains("footprint 'R2'") && refusal.reason.contains("ellipse graphic"),
        "{refusal}"
    );
    assert!(sent.lock().unwrap().is_empty());
}

/// Append a synthetic future-KiCad unknown field (field 1000, varint 1).
fn with_future_field(item: &prost_types::Any) -> prost_types::Any {
    let mut out = item.clone();
    prost::encoding::encode_key(1000, prost::encoding::WireType::Varint, &mut out.value);
    prost::encoding::encode_varint(1, &mut out.value);
    out
}

/// Library updates and graphic edits send a footprint without a child it had.
#[test]
fn an_update_that_drops_a_child_with_unread_data_is_refused() {
    let held = captured();
    let r1 = footprint(&held, "R1");
    let r1_with_future_child = edited::<board::FootprintInstance>(&r1, |fp| {
        for item in &mut fp.definition.as_mut().unwrap().items {
            if builders::any_is(item, "kiapi.board.types.BoardGraphicShape") {
                *item = with_future_field(item);
            }
        }
    });
    let (mock, sent) = kicad_holding(vec![r1_with_future_child.clone()]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();
    let without = |base: &prost_types::Any, child: &str| {
        edited::<board::FootprintInstance>(base, |fp| {
            let items = &mut fp.definition.as_mut().unwrap().items;
            let all = items.len();
            items.retain(|item| !builders::any_is(item, child));
            assert!(items.len() < all, "missing {child}");
        })
    };

    let update = without(&r1_with_future_child, "kiapi.board.types.BoardGraphicShape");
    let error = client
        .update_items_in(doc_for(BOARD), vec![update])
        .unwrap_err();
    let refusal = PreflightRefusal::from_error(&error).expect("preflight refusal");
    assert!(
        refusal.reason.contains("field 1000"),
        "expected field 1000 refusal: {refusal}"
    );
    assert!(sent.lock().unwrap().is_empty());

    // The footprint's text holds nothing unread, so removing it is an edit
    // like any other.
    client
        .update_items_in(
            doc_for(BOARD),
            vec![without(
                &r1_with_future_child,
                "kiapi.board.types.BoardText",
            )],
        )
        .unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1);
}

/// KiCad 11 sends a border stroke for every text box; now that `border_stroke`
/// is native in the vendored schema, removing such a text box succeeds.
#[test]
fn a_footprint_text_box_with_only_its_border_stroke_can_be_removed() {
    let held = captured();
    let text_box = held
        .iter()
        .find(|item| builders::any_is(item, "kiapi.board.types.BoardTextBox"))
        .unwrap();
    let text_box = edited::<board::BoardTextBox>(text_box, |tb| {
        tb.border_stroke = Some(kiapi::common::types::StrokeAttributes::default());
    });
    let without = footprint(&held, "R1");
    let with = edited::<board::FootprintInstance>(&without, |fp| {
        fp.definition.as_mut().unwrap().items.push(text_box.clone());
    });
    let (mock, sent) = kicad_holding(vec![with]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();

    client
        .update_items_in(doc_for(BOARD), vec![without])
        .unwrap();

    assert_eq!(sent.lock().unwrap().len(), 1);
}

/// Undoing a move sends a footprint's pads and graphics as they were first
/// read, with any unread fields decoding a footprint leaves alone.
#[test]
fn an_item_that_still_holds_its_unread_fields_does_not_get_them_twice() {
    let base_fp = footprint(&captured(), "R1");
    let first_read = edited::<board::FootprintInstance>(&base_fp, |fp| {
        for item in &mut fp.definition.as_mut().unwrap().items {
            if builders::any_is(item, "kiapi.board.types.Pad") {
                *item = with_future_field(item);
                break;
            }
        }
    });
    let (mock, sent) = kicad_holding(vec![first_read.clone()]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();
    let count_future_tag = |item: &prost_types::Any| {
        let fp = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
        let mut count = 0;
        for child in fp.definition.unwrap().items {
            if builders::any_is(&child, "kiapi.board.types.Pad") {
                let mut rest = child.value.as_slice();
                while !rest.is_empty() {
                    let (num, wire) = prost::encoding::decode_key(&mut rest).unwrap();
                    prost::encoding::skip_field(wire, num, &mut rest, Default::default()).unwrap();
                    if num == 1000 {
                        count += 1;
                    }
                }
            }
        }
        count
    };
    assert_eq!(count_future_tag(&first_read), 1);

    client
        .update_items_in(doc_for(BOARD), vec![first_read])
        .unwrap();

    assert_eq!(count_future_tag(&sent.lock().unwrap()[0]), 1);
}

/// A recovering commit runs on a client of its own and keeps unread fields.
#[test]
fn a_recovering_commit_keeps_fields_of_items_read_before_it() {
    let held = pm_captured();
    let k10_via = as_kicad10_post_machined_item(&pm_via_raw(&held, PM_FRONT_VIA_ID));
    let (mock, sent) = kicad_holding(vec![k10_via.clone()]);
    let client = KiCadIpcClient::new(&mock.url);
    let read = client
        .get_items_of_types_in(doc_for(BOARD), &[KiCadObjectType::KotPcbVia])
        .unwrap();
    let mut via = board::Via::decode(read[0].value.as_slice()).unwrap();
    via.position = Some(builders::vec2(106.0, 101.0));
    let update = builders::pack_any(&via, "kiapi.board.types.Via");

    client
        .run_commit_recovering_in(doc_for(BOARD), "Edit via", |scoped| {
            scoped.update_items_in(doc_for(BOARD), vec![update])
        })
        .unwrap();

    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&sent.lock().unwrap()[0].value, 3, 12)),
        sorted_wire_fields(&raw_post_machining(&k10_via.value, 3, 12))
    );
}

const MODEL: &str = "kiapi.board.types.Footprint3DModel";

/// `footprint` with its 3D model changed by `edit`, or removed for `None`.
fn with_model(
    footprint: &prost_types::Any,
    edit: Option<fn(&mut board::Footprint3DModel)>,
) -> prost_types::Any {
    edited::<board::FootprintInstance>(footprint, |fp| {
        let items = &mut fp.definition.as_mut().unwrap().items;
        let position = items
            .iter()
            .position(|item| builders::any_is(item, MODEL))
            .unwrap();
        match edit {
            Some(edit) => items[position] = edited(&items[position], edit),
            None => drop(items.remove(position)),
        }
    })
}

const R_0805: &str = "${KICAD10_3DMODEL_DIR}/Resistor_SMD.3dshapes/R_0805_2012Metric.step";

fn replace_filename(model: &mut board::Footprint3DModel) {
    model.filename = R_0805.into();
}

/// KiCad sends a `-0` model offset, which decoding drops like a zero, so it
/// is no data from a newer KiCad.
#[test]
fn a_model_with_a_negative_zero_offset_can_be_replaced_or_removed() {
    let held = decode_capture(include_bytes!("../fixtures/negative_zero_model.ipc.bin"));
    let r1 = footprint(&held, "R1");
    let definition = board::FootprintInstance::decode(r1.value.as_slice())
        .unwrap()
        .definition
        .unwrap();
    let model = definition
        .items
        .iter()
        .find(|item| builders::any_is(item, MODEL))
        .unwrap();
    let negative_zero = (-0.0f64).to_le_bytes();
    assert!(model.value.windows(8).any(|bytes| bytes == negative_zero));
    assert!(
        edited::<board::Footprint3DModel>(model, |_| {}).value.len() < model.value.len(),
        "decoding keeps the -0"
    );
    let (mock, sent) = kicad_holding(held);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();

    for edit in [Some(replace_filename as fn(&mut _)), None] {
        client
            .update_items_in(doc_for(BOARD), vec![with_model(&r1, edit)])
            .unwrap();
    }

    let sent = sent.lock().unwrap();
    assert!(holds(&sent[0], "R_0805_2012Metric") && !holds(&sent[1], ".step"));
}

/// Replaces and removes the `-0` model of a copy of
/// `negative_zero_model.kicad_pcb` in a running KiCad 11. With
/// `COPPERPOUR_CAPTURE_IPC_FIXTURE` set, first writes the capture.
#[test]
#[ignore = "requires KiCad 11 with a copy of negative_zero_model.kicad_pcb open and IPC enabled"]
fn kicad_11_edits_a_model_with_a_negative_zero_offset() {
    use copperpour_ipc::types::{IpcFootprint3DModelEdit, IpcFootprint3DModelEditOutcome};

    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let client = KiCadIpcClient::new(socket);
    let document = client.get_open_documents().unwrap().remove(0);
    let items = client
        .get_items_of_types_in(document.clone(), &[KiCadObjectType::KotPcbFootprint])
        .unwrap();
    if std::env::var("COPPERPOUR_CAPTURE_IPC_FIXTURE").is_ok() {
        capture_items(&items, "negative_zero_model.ipc.bin");
    }
    let edit = |edit: IpcFootprint3DModelEdit| {
        let before = client
            .footprint_3d_model_snapshot_in(document.clone(), "R1")
            .unwrap();
        let outcome = client
            .edit_footprint_3d_models_in(document.clone(), "R1", before, edit)
            .unwrap();
        assert!(
            matches!(
                outcome,
                IpcFootprint3DModelEditOutcome::Applied { changed: true, .. }
            ),
            "{outcome:?}"
        );
    };
    let mut model = client
        .footprint_3d_model_snapshot_in(document.clone(), "R1")
        .unwrap()
        .models
        .remove(0);
    model.filename = R_0805.into();

    edit(IpcFootprint3DModelEdit::Replace { index: 0, model });
    let replaced = client
        .save_verified_board_snapshot_in(document.clone())
        .unwrap();
    assert!(replaced.contains("R_0805_2012Metric.step"), "{replaced}");
    edit(IpcFootprint3DModelEdit::Remove { index: 0 });

    let after = client.save_verified_board_snapshot_in(document).unwrap();
    assert!(!after.contains("(model"), "{after}");
}

/// Sends every item of the fixture board back to a running KiCad 11 through
/// the same calls, then compares the board text. With
/// `COPPERPOUR_CAPTURE_IPC_FIXTURE` set, first writes the capture.
#[test]
#[ignore = "requires KiCad 11 with a copy of kicad11_only_fields.kicad_pcb open and IPC enabled"]
fn kicad_11_keeps_its_own_fields_after_live_updates() {
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let client = KiCadIpcClient::new(socket);
    let document = client.get_open_documents().unwrap().remove(0);
    let items = client
        .get_items_of_types_in(document.clone(), &TYPES)
        .unwrap();
    if std::env::var("COPPERPOUR_CAPTURE_IPC_FIXTURE").is_ok() {
        capture_items(&items, "kicad11_only_fields.ipc.bin");
    }
    let kept = |text: &str| {
        [
            "custom_property",
            "fp_ellipse",
            "(size 1.25)",
            "(gap 0.75)",
            "squares",
        ]
        .map(|needle| text.matches(needle).count())
    };
    let before = client
        .save_verified_board_snapshot_in(document.clone())
        .unwrap();
    assert_eq!(kept(&before), [9, 1, 1, 1, 1]);

    client
        .run_commit("Send every item back", |client| {
            client.update_items_in(document.clone(), items.iter().map(unchanged).collect())
        })
        .unwrap();
    client.move_footprint("R1", 112.0, 101.0).unwrap();
    assert!(client.move_footprint("R2", 122.0, 101.0).is_err());

    let after = client.save_verified_board_snapshot_in(document).unwrap();
    assert_eq!(kept(&after), kept(&before));
}

/// Moves and turns both footprints of a copy of
/// `extruded_body_kicad11.kicad_pcb` in a running KiCad 11 and compares their
/// extruded bodies in the board text (#1903). With
/// `COPPERPOUR_CAPTURE_IPC_FIXTURE` set, first writes the capture.
#[test]
#[ignore = "requires KiCad 11 with a copy of extruded_body_kicad11.kicad_pcb open and IPC enabled"]
fn kicad_11_keeps_an_extruded_body_when_its_footprint_is_moved_and_turned() {
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let client = KiCadIpcClient::new(socket);
    let document = client.get_open_documents().unwrap().remove(0);
    if std::env::var("COPPERPOUR_CAPTURE_IPC_FIXTURE").is_ok() {
        let items = client
            .get_items_of_types_in(document.clone(), &[KiCadObjectType::KotPcbFootprint])
            .unwrap();
        capture_items(&items, "extruded_body_kicad11.ipc.bin");
    }
    let text = || {
        client
            .save_verified_board_snapshot_in(document.clone())
            .unwrap()
    };
    let bodies = |text: &str| -> Vec<String> {
        text.split("(model")
            .skip(1)
            .map(|rest| rest.split("\n\t\t)").next().unwrap().to_string())
            .collect()
    };
    let before = bodies(&text());
    assert_eq!(before.len(), 2);
    assert!(before.iter().all(|body| body.contains("(type extruded)")));

    for (reference, x) in [("R1", 105.0), ("R2", 125.0)] {
        client.move_footprint(reference, x, 110.0).unwrap();
        client.rotate_footprint(reference, 75.0).unwrap();
    }

    let after = text();
    assert_eq!(after.matches("(rotate 75)").count(), 2, "{after}");
    assert_eq!(bodies(&after), before);
}

// ─── KiCad 11 post-machined vias and pads (#2077) ─────────────────────────────

const PM_BOARD: &str = "post_machined_via_kicad11.kicad_pcb";
const PM_FRONT_VIA_ID: &str = "89bafc26-f4d9-4223-9ba3-6734d6283372";
const PM_BACK_VIA_ID: &str = "76b04139-95d9-4192-b078-9165256a87f0";
const PM_PLAIN_VIA_ID: &str = "4db91ab4-8301-414d-a6ee-d1d978dbcbb7";

fn pm_captured() -> Vec<prost_types::Any> {
    decode_capture(include_bytes!(
        "../fixtures/post_machined_via_kicad11.ipc.bin"
    ))
}

/// Extract raw top-level field 1 (`KIID.value`) without decoding `PadStack`.
fn raw_kiid(bytes: &[u8]) -> Option<String> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    while !rest.is_empty() {
        let (number, wire) = decode_key(&mut rest).ok()?;
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).ok()?;
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            WireType::StartGroup | WireType::EndGroup => return None,
        };
        let content = rest.get(..len)?;
        rest = &rest[len..];
        if number == 1 && wire == WireType::LengthDelimited {
            return kiapi::common::types::Kiid::decode(content)
                .ok()
                .map(|k| k.value);
        }
    }
    None
}

fn pm_via_raw(items: &[prost_types::Any], id: &str) -> prost_types::Any {
    items
        .iter()
        .find(|item| {
            builders::any_is(item, "kiapi.board.types.Via")
                && raw_kiid(item.value.as_slice()).as_deref() == Some(id)
        })
        .unwrap_or_else(|| panic!("missing via {id}"))
        .clone()
}

fn pm_pad_raw(items: &[prost_types::Any], number: &str) -> prost_types::Any {
    let j1 = footprint(items, "J1");
    let fp = board::FootprintInstance::decode(j1.value.as_slice()).unwrap();
    fp.definition
        .unwrap()
        .items
        .into_iter()
        .find(|item| {
            builders::any_is(item, "kiapi.board.types.Pad") && {
                // `Pad.number` is field 3 (string).
                let mut rest = item.value.as_slice();
                while !rest.is_empty() {
                    let Ok((field, wire)) = prost::encoding::decode_key(&mut rest) else {
                        break;
                    };
                    let Some(len) = (match wire {
                        prost::encoding::WireType::Varint => {
                            prost::encoding::decode_varint(&mut rest).ok().map(|_| 0)
                        }
                        prost::encoding::WireType::SixtyFourBit => Some(8),
                        prost::encoding::WireType::ThirtyTwoBit => Some(4),
                        prost::encoding::WireType::LengthDelimited => {
                            prost::encoding::decode_varint(&mut rest)
                                .ok()
                                .and_then(|n| usize::try_from(n).ok())
                        }
                        _ => break,
                    }) else {
                        break;
                    };
                    let Some(content) = rest.get(..len) else {
                        break;
                    };
                    rest = &rest[len..];
                    if field == 3 && content == number.as_bytes() {
                        return true;
                    }
                }
                false
            }
        })
        .unwrap_or_else(|| panic!("missing pad {number}"))
}

/// Extract raw submessage content of `field_number` from `bytes`.
fn raw_submessage(bytes: &[u8], field_number: u32) -> Option<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    while !rest.is_empty() {
        let (number, wire) = decode_key(&mut rest).ok()?;
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).ok()?;
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            WireType::StartGroup | WireType::EndGroup => return None,
        };
        let content = rest.get(..len)?;
        rest = &rest[len..];
        if number == field_number && wire == WireType::LengthDelimited {
            return Some(content.to_vec());
        }
    }
    None
}

fn raw_post_machining(bytes: &[u8], pad_stack_field: u32, pm_field: u32) -> Vec<u8> {
    let stack = raw_submessage(bytes, pad_stack_field).expect("pad_stack");
    raw_submessage(&stack, pm_field).expect("post_machining")
}

fn sorted_wire_fields(bytes: &[u8]) -> Vec<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let start = rest;
        let (_, wire) = decode_key(&mut rest).expect("valid field key");
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).expect("valid varint");
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => {
                usize::try_from(decode_varint(&mut rest).expect("valid length")).expect("fits")
            }
            WireType::StartGroup | WireType::EndGroup => panic!("unexpected group"),
        };
        rest = &rest[len..];
        fields.push(start[..start.len() - rest.len()].to_vec());
    }
    fields.sort_unstable();
    fields
}

/// Rewrite length-delimited field `number` inside `bytes` using `rewrite`.
fn rewrite_submessage(
    bytes: &[u8],
    match_field: impl Fn(u32) -> bool,
    mut rewrite: impl FnMut(u32, &[u8]) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut out = Vec::new();
    let mut changed = false;
    while !rest.is_empty() {
        let start = rest;
        let (number, wire) = decode_key(&mut rest).ok()?;
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).ok()?;
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            WireType::StartGroup | WireType::EndGroup => return None,
        };
        let content = rest.get(..len)?;
        rest = &rest[len..];
        let raw = &start[..start.len() - rest.len()];
        if wire == WireType::LengthDelimited
            && match_field(number)
            && let Some(updated) = rewrite(number, content)
        {
            changed = true;
            prost::encoding::bytes::encode(number, &updated, &mut out);
        } else {
            out.extend(raw);
        }
    }
    changed.then_some(out)
}

/// Rewrite a KiCad 11 `PostMachiningProperties` submessage into KiCad 10's
/// `int32` varint wire form (`size`/`depth`/`angle` as varints).
fn kicad10_post_machining_props(bytes: &[u8]) -> Vec<u8> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let start = rest;
        let (number, wire) = decode_key(&mut rest).unwrap();
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).unwrap();
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => {
                usize::try_from(decode_varint(&mut rest).unwrap()).unwrap()
            }
            WireType::StartGroup | WireType::EndGroup => panic!("unexpected group"),
        };
        let content = &rest[..len];
        rest = &rest[len..];
        match number {
            2 => {
                let d = kiapi::common::types::Distance::decode(content).unwrap();
                let v = i32::try_from(d.value_nm).unwrap();
                prost::encoding::int32::encode(2, &v, &mut out);
            }
            3 => {
                let d = kiapi::common::types::Distance::decode(content).unwrap();
                let v = i32::try_from(d.value_nm).unwrap();
                prost::encoding::int32::encode(3, &v, &mut out);
            }
            4 => {
                let a = kiapi::common::types::Angle::decode(content).unwrap();
                let v = (a.value_degrees * 10.0).round() as i32;
                prost::encoding::int32::encode(4, &v, &mut out);
            }
            _ => out.extend(&start[..start.len() - rest.len()]),
        }
    }
    out
}

fn as_kicad10_post_machined_item(item: &prost_types::Any) -> prost_types::Any {
    let updated = match builders::any_type_name(item) {
        "kiapi.board.types.Via" => rewrite_submessage(
            &item.value,
            |n| n == 3,
            |_, stack| {
                rewrite_submessage(
                    stack,
                    |n| matches!(n, 12 | 13),
                    |_, pm| Some(kicad10_post_machining_props(pm)),
                )
            },
        ),
        "kiapi.board.types.Pad" => rewrite_submessage(
            &item.value,
            |n| n == 6,
            |_, stack| {
                rewrite_submessage(
                    stack,
                    |n| matches!(n, 12 | 13),
                    |_, pm| Some(kicad10_post_machining_props(pm)),
                )
            },
        ),
        "kiapi.board.types.FootprintInstance" => rewrite_submessage(
            &item.value,
            |n| n == 6,
            |_, def| {
                rewrite_submessage(
                    def,
                    |n| n == 11,
                    |_, child_bytes| {
                        let mut child = prost_types::Any::decode(child_bytes).ok()?;
                        if !builders::any_is(&child, "kiapi.board.types.Pad") {
                            return None;
                        }
                        let rewritten = as_kicad10_post_machined_item(&child);
                        (rewritten.value != child.value).then(|| {
                            child.value = rewritten.value;
                            child.encode_to_vec()
                        })
                    },
                )
            },
        ),
        _ => None,
    };
    prost_types::Any {
        type_url: item.type_url.clone(),
        value: updated.unwrap_or_else(|| item.value.clone()),
    }
}

#[test]
fn post_machined_via_kicad11_decodes_and_round_trips_directly() {
    let held = pm_captured();
    let raw_front = pm_via_raw(&held, PM_FRONT_VIA_ID);
    let raw_back = pm_via_raw(&held, PM_BACK_VIA_ID);
    let raw_pad = pm_pad_raw(&held, "1");

    // Under the vendored 11.0.0-rc1 schema, KiCad 11 decodes directly.
    let front_via = board::Via::decode(raw_front.value.as_slice()).unwrap();
    let back_via = board::Via::decode(raw_back.value.as_slice()).unwrap();
    let pad = board::Pad::decode(raw_pad.value.as_slice()).unwrap();
    let front_pm = front_via
        .pad_stack
        .as_ref()
        .unwrap()
        .front_post_machining
        .as_ref()
        .unwrap();
    assert_eq!(
        front_pm.mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );
    assert_eq!(front_pm.size.unwrap().value_nm, 1_600_000);
    assert_eq!(front_pm.depth.unwrap().value_nm, 500_000);
    let back_pm = back_via
        .pad_stack
        .as_ref()
        .unwrap()
        .back_post_machining
        .as_ref()
        .unwrap();
    assert_eq!(
        back_pm.mode,
        board::ViaDrillPostMachiningMode::VdpmCountersink as i32
    );
    assert_eq!(back_pm.size.unwrap().value_nm, 1_800_000);
    assert_eq!(back_pm.depth.unwrap().value_nm, 600_000);
    assert_eq!(back_pm.angle.unwrap().value_degrees, 90.0);
    let pad_pm = pad
        .pad_stack
        .as_ref()
        .unwrap()
        .front_post_machining
        .as_ref()
        .unwrap();
    assert_eq!(
        pad_pm.mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );
    assert_eq!(pad_pm.size.unwrap().value_nm, 2_000_000);
    assert_eq!(pad_pm.depth.unwrap().value_nm, 400_000);

    let (mock, sent) = kicad_holding(held);
    let client = KiCadIpcClient::new(&mock.url);
    let mut moved_front = front_via;
    moved_front.position = Some(builders::vec2(106.0, 101.0));
    let mut moved_back = back_via;
    moved_back.position = Some(builders::vec2(111.0, 101.0));
    client
        .get_items_of_types_in(
            doc_for(PM_BOARD),
            &[KiCadObjectType::KotPcbVia, KiCadObjectType::KotPcbFootprint],
        )
        .unwrap();
    client
        .update_items_in(
            doc_for(PM_BOARD),
            vec![
                builders::pack_any(&moved_front, "kiapi.board.types.Via"),
                builders::pack_any(&moved_back, "kiapi.board.types.Via"),
            ],
        )
        .unwrap();
    let updates = sent.lock().unwrap().clone();
    assert_eq!(updates.len(), 2);
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&updates[0].value, 3, 12)),
        sorted_wire_fields(&raw_post_machining(&raw_front.value, 3, 12))
    );
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&updates[1].value, 3, 13)),
        sorted_wire_fields(&raw_post_machining(&raw_back.value, 3, 13))
    );

    client.move_footprint("J1", 96.0, 102.0).unwrap();
    let moved_j1 = sent.lock().unwrap().pop().unwrap();
    let moved_pad = pm_pad_raw(&[moved_j1], "1");
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&moved_pad.value, 6, 12)),
        sorted_wire_fields(&raw_post_machining(&raw_pad.value, 6, 12))
    );
}

#[test]
fn post_machined_via_kicad10_decodes_and_round_trips_wire_fields() {
    let held: Vec<_> = pm_captured()
        .iter()
        .map(as_kicad10_post_machined_item)
        .collect();
    let raw_front = pm_via_raw(&held, PM_FRONT_VIA_ID);
    let raw_back = pm_via_raw(&held, PM_BACK_VIA_ID);
    let raw_pad = pm_pad_raw(&held, "1");

    // Without the KiCad 10 wire bridge, prost rejects KiCad 10's int32 varints.
    assert!(board::Via::decode(raw_front.value.as_slice()).is_err());
    assert!(board::Via::decode(raw_back.value.as_slice()).is_err());
    assert!(board::Pad::decode(raw_pad.value.as_slice()).is_err());

    let (mock, sent) = kicad_holding(held.clone());
    let client = KiCadIpcClient::new(&mock.url);
    let items = client
        .get_items_of_types_in(
            doc_for(PM_BOARD),
            &[KiCadObjectType::KotPcbVia, KiCadObjectType::KotPcbFootprint],
        )
        .unwrap();

    let front = items
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(PM_FRONT_VIA_ID))
        .unwrap();
    let back = items
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(PM_BACK_VIA_ID))
        .unwrap();
    let plain = items
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(PM_PLAIN_VIA_ID))
        .unwrap();
    let front_via = board::Via::decode(front.value.as_slice()).unwrap();
    let back_via = board::Via::decode(back.value.as_slice()).unwrap();
    let plain_via = board::Via::decode(plain.value.as_slice()).unwrap();
    assert_eq!(
        front_via
            .pad_stack
            .as_ref()
            .unwrap()
            .front_post_machining
            .as_ref()
            .unwrap()
            .mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );
    assert_eq!(
        back_via
            .pad_stack
            .as_ref()
            .unwrap()
            .back_post_machining
            .as_ref()
            .unwrap()
            .mode,
        board::ViaDrillPostMachiningMode::VdpmCountersink as i32
    );
    assert!(
        plain_via
            .pad_stack
            .as_ref()
            .unwrap()
            .front_post_machining
            .is_none()
    );
    assert_eq!(front_via.position.unwrap(), builders::vec2(105.0, 100.0));
    assert_eq!(back_via.position.unwrap(), builders::vec2(110.0, 100.0));
    assert_eq!(plain_via.position.unwrap(), builders::vec2(115.0, 100.0));

    let j1_pad = pm_pad_raw(&items, "1");
    let decoded_pad = board::Pad::decode(j1_pad.value.as_slice()).unwrap();
    assert_eq!(
        decoded_pad
            .pad_stack
            .as_ref()
            .unwrap()
            .front_post_machining
            .as_ref()
            .unwrap()
            .mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );

    // Move front-counterbored and back-countersunk vias and assert exact
    // KiCad 10 post-machining varint bytes are preserved on UpdateItems.
    let mut moved_front = front_via.clone();
    moved_front.position = Some(builders::vec2(106.0, 101.0));
    let mut moved_back = back_via.clone();
    moved_back.position = Some(builders::vec2(111.0, 101.0));
    client
        .update_items_in(
            doc_for(PM_BOARD),
            vec![
                builders::pack_any(&moved_front, "kiapi.board.types.Via"),
                builders::pack_any(&moved_back, "kiapi.board.types.Via"),
            ],
        )
        .unwrap();
    let updates = sent.lock().unwrap().clone();
    assert_eq!(updates.len(), 2);
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&updates[0].value, 3, 12)),
        sorted_wire_fields(&raw_post_machining(&raw_front.value, 3, 12))
    );
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&updates[1].value, 3, 13)),
        sorted_wire_fields(&raw_post_machining(&raw_back.value, 3, 13))
    );

    // Moving J1 keeps pad 1's KiCad 10 front_post_machining varint wire bytes.
    client.move_footprint("J1", 96.0, 102.0).unwrap();
    let moved_j1 = sent.lock().unwrap().pop().unwrap();
    let moved_pad = pm_pad_raw(&[moved_j1], "1");
    assert_eq!(
        sorted_wire_fields(&raw_post_machining(&moved_pad.value, 6, 12)),
        sorted_wire_fields(&raw_post_machining(&raw_pad.value, 6, 12))
    );
}

#[test]
fn dropping_post_machining_submessage_is_refused() {
    let held: Vec<_> = pm_captured()
        .iter()
        .map(as_kicad10_post_machined_item)
        .collect();
    let (mock, sent) = kicad_holding(held);
    let client = KiCadIpcClient::new(&mock.url);
    let items = client
        .get_items_of_types_in(
            doc_for(PM_BOARD),
            &[KiCadObjectType::KotPcbVia, KiCadObjectType::KotPcbFootprint],
        )
        .unwrap();

    // Drop front_post_machining on via 1.
    let front = items
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(PM_FRONT_VIA_ID))
        .unwrap();
    let mut front_via = board::Via::decode(front.value.as_slice()).unwrap();
    front_via.pad_stack.as_mut().unwrap().front_post_machining = None;
    let err = client
        .update_items_in(
            doc_for(PM_BOARD),
            vec![builders::pack_any(&front_via, "kiapi.board.types.Via")],
        )
        .unwrap_err();
    let refusal = PreflightRefusal::from_error(&err).expect("preflight refusal");
    assert!(refusal.reason.contains("field 3.12."), "{refusal}");
    assert!(sent.lock().unwrap().is_empty());

    // Drop back_post_machining on via 2.
    let back = items
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(PM_BACK_VIA_ID))
        .unwrap();
    let mut back_via = board::Via::decode(back.value.as_slice()).unwrap();
    back_via.pad_stack.as_mut().unwrap().back_post_machining = None;
    let err = client
        .update_items_in(
            doc_for(PM_BOARD),
            vec![builders::pack_any(&back_via, "kiapi.board.types.Via")],
        )
        .unwrap_err();
    let refusal = PreflightRefusal::from_error(&err).expect("preflight refusal");
    assert!(refusal.reason.contains("field 3.13."), "{refusal}");
    assert!(sent.lock().unwrap().is_empty());

    // Clear front_post_machining on J1 pad 1.
    let j1 = footprint(&items, "J1");
    let cleared_j1 = edited::<board::FootprintInstance>(&j1, |fp| {
        for item in &mut fp.definition.as_mut().unwrap().items {
            if builders::any_is(item, "kiapi.board.types.Pad") {
                let mut pad = board::Pad::decode(item.value.as_slice()).unwrap();
                if pad.number == "1" {
                    pad.pad_stack.as_mut().unwrap().front_post_machining = None;
                    item.value = pad.encode_to_vec();
                }
            }
        }
    });
    let err = client
        .update_items_in(doc_for(PM_BOARD), vec![cleared_j1])
        .unwrap_err();
    let refusal = PreflightRefusal::from_error(&err).expect("preflight refusal");
    assert!(refusal.reason.contains("field 6.12."), "{refusal}");
    assert!(sent.lock().unwrap().is_empty());

    // Drop J1 pad 1 entirely.
    let dropped_pad_j1 = edited::<board::FootprintInstance>(&j1, |fp| {
        fp.definition.as_mut().unwrap().items.retain(|item| {
            !builders::any_is(item, "kiapi.board.types.Pad")
                || board::Pad::decode(item.value.as_slice()).unwrap().number != "1"
        });
    });
    let err = client
        .update_items_in(doc_for(PM_BOARD), vec![dropped_pad_j1])
        .unwrap_err();
    let refusal = PreflightRefusal::from_error(&err).expect("preflight refusal");
    assert!(refusal.reason.contains("field 6.12."), "{refusal}");
    assert!(sent.lock().unwrap().is_empty());
}

#[test]
fn sibling_replies_with_kicad10_post_machining_decode() {
    let held: Vec<_> = pm_captured()
        .iter()
        .map(as_kicad10_post_machined_item)
        .collect();
    let raw_front = pm_via_raw(&held, PM_FRONT_VIA_ID);
    let raw_back = pm_via_raw(&held, PM_BACK_VIA_ID);
    let raw_pad = pm_pad_raw(&held, "1");
    let raw_j1 = footprint(&held, "J1");
    let pm_front_stack_bytes = raw_submessage(&raw_front.value, 3).unwrap();
    let pm_back_stack_bytes = raw_submessage(&raw_back.value, 3).unwrap();

    let mut net_class_bytes = Vec::new();
    let mut board_settings_bytes = Vec::new();
    prost::encoding::bytes::encode(6, &pm_front_stack_bytes, &mut board_settings_bytes);
    prost::encoding::bytes::encode(7, &pm_back_stack_bytes, &mut board_settings_bytes);
    prost::encoding::string::encode(1, &"Power".to_string(), &mut net_class_bytes);
    prost::encoding::bytes::encode(3, &board_settings_bytes, &mut net_class_bytes);
    let net_class = kiapi::common::project::NetClass::decode(net_class_bytes.as_slice());
    assert!(
        net_class.is_err(),
        "raw KiCad 10 NetClass must fail without bridge"
    );

    // Raw NetClassesResponse and NetClassForNetsResponse bytes.
    let mut nc_resp_bytes = Vec::new();
    prost::encoding::bytes::encode(1, &net_class_bytes, &mut nc_resp_bytes);
    let mut nc_for_nets_entry = Vec::new();
    prost::encoding::string::encode(1, &"GND".to_string(), &mut nc_for_nets_entry);
    prost::encoding::bytes::encode(2, &net_class_bytes, &mut nc_for_nets_entry);
    let mut nc_for_nets_bytes = Vec::new();
    prost::encoding::bytes::encode(1, &nc_for_nets_entry, &mut nc_for_nets_bytes);

    let board_doc = doc_for(PM_BOARD);
    let doc_for_reply = board_doc.clone();
    let raw_front_clone = raw_front.clone();
    let raw_back_clone = raw_back.clone();
    let raw_pad_clone = raw_pad.clone();
    let raw_j1_clone = raw_j1.clone();
    let mock = spawn_mock(move |request| {
        let cmd = request.message.expect("command");
        let name = builders::any_type_name(&cmd);
        let ok = kiapi::common::types::ItemRequestStatus::IrsOk as i32;
        Some(match name.rsplit('.').next().unwrap_or(name) {
            "GetOpenDocuments" => answer(
                &commands::GetOpenDocumentsResponse {
                    documents: vec![doc_for_reply.clone()],
                },
                "GetOpenDocumentsResponse",
            ),
            "GetSelection" => answer(
                &commands::SelectionResponse {
                    items: vec![raw_front_clone.clone(), raw_pad_clone.clone()],
                },
                "SelectionResponse",
            ),
            "GetItemsById" => answer(
                &commands::GetItemsResponse {
                    header: None,
                    status: ok,
                    items: vec![raw_front_clone.clone(), raw_back_clone.clone()],
                },
                "GetItemsResponse",
            ),
            "GetItems" => answer(
                &commands::GetItemsResponse {
                    header: None,
                    status: ok,
                    items: vec![raw_j1_clone.clone()],
                },
                "GetItemsResponse",
            ),
            "CreateItems" => answer(
                &commands::CreateItemsResponse {
                    header: None,
                    status: ok,
                    created_items: vec![commands::ItemCreationResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(raw_front_clone.clone()),
                    }],
                },
                "CreateItemsResponse",
            ),
            "UpdateItems" => answer(
                &commands::UpdateItemsResponse {
                    header: None,
                    status: ok,
                    updated_items: vec![commands::ItemUpdateResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(raw_back_clone.clone()),
                    }],
                },
                "UpdateItemsResponse",
            ),
            "FlipItems" => answer(
                &kiapi::board::commands::FlipItemsResponse {
                    header: None,
                    status: ok,
                    flipped_items: vec![kiapi::board::commands::ItemFlipResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(raw_j1_clone.clone()),
                    }],
                },
                "FlipItemsResponse",
            ),
            "GetNets" => reply_with(builders::pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: vec![builders::net("GND", 1)],
                },
                "kiapi.board.commands.NetsResponse",
            )),
            "GetNetClasses" => reply_with(prost_types::Any {
                type_url: "type.googleapis.com/kiapi.common.commands.NetClassesResponse".into(),
                value: nc_resp_bytes.clone(),
            }),
            "GetNetClassForNets" => reply_with(prost_types::Any {
                type_url: "type.googleapis.com/kiapi.board.commands.NetClassForNetsResponse".into(),
                value: nc_for_nets_bytes.clone(),
            }),
            "BeginCommit" => answer(
                &commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid { value: "c1".into() }),
                },
                "BeginCommitResponse",
            ),
            "SaveDocumentToString" => answer(
                &commands::SavedDocumentResponse {
                    document: Some(doc_for_reply.clone()),
                    contents: "(kicad_pcb)".into(),
                },
                "SavedDocumentResponse",
            ),
            "EndCommit" => answer(&commands::EndCommitResponse {}, "EndCommitResponse"),
            _ => ok_response(),
        })
    });

    let client = KiCadIpcClient::new(&mock.url);

    // SelectionResponse
    let proj = board_doc.project.as_ref().unwrap();
    let target = copperpour_ipc::IpcEditorDocument {
        editor: copperpour_ipc::IpcEditorKind::Pcb,
        project: Some(copperpour_ipc::IpcProjectIdentity {
            name: proj.name.clone(),
            path: proj.path.clone(),
        }),
        document_path: Some(
            std::path::PathBuf::from(&proj.path)
                .join(PM_BOARD)
                .display()
                .to_string(),
        ),
        sheet_instance_path: None,
    };
    let sel = client.observe_selection(&target).unwrap();
    assert_eq!(sel.selected_objects.len(), 2);
    assert_eq!(sel.selected_objects[0].object_type, "pcb_via");
    assert_eq!(sel.selected_objects[1].object_type, "pcb_pad");

    // GetItemsById
    let by_id = client
        .get_items_by_id_in(
            board_doc.clone(),
            &[PM_FRONT_VIA_ID.into(), PM_BACK_VIA_ID.into()],
        )
        .unwrap();
    assert_eq!(by_id.len(), 2);
    assert!(board::Via::decode(by_id[0].value.as_slice()).is_ok());
    assert!(board::Via::decode(by_id[1].value.as_slice()).is_ok());

    // CreateItemsResponse echoing a KiCad 10 post-machined via
    let created = client
        .create_items_in_returning(
            board_doc.clone(),
            vec![builders::pack_any(
                &builders::build_via("GND", 1, 1.0, 2.0, 0.8, 0.4),
                "kiapi.board.types.Via",
            )],
        )
        .unwrap();
    assert!(board::Via::decode(created[0].value.as_slice()).is_ok());

    // UpdateItemsResponse echoing a KiCad 10 post-machined via
    client
        .update_items_in(
            board_doc.clone(),
            vec![builders::pack_any(
                &builders::build_via("GND", 1, 1.0, 2.0, 0.8, 0.4),
                "kiapi.board.types.Via",
            )],
        )
        .unwrap();

    // FlipItemsResponse echoing a footprint with KiCad 10 post-machined pad
    let flipped = client.flip_footprint("J1", None, "B.Cu").unwrap();
    assert!(
        matches!(
            flipped,
            copperpour_ipc::types::IpcFlipOutcome::Uncertain { .. }
        ),
        "unexpected flip outcome: {flipped:?}"
    );

    // NetClassesResponse & NetClassForNetsResponse
    let classes = client.get_net_classes().unwrap();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].name, "Power");
    assert_eq!(
        classes[0]
            .board
            .as_ref()
            .unwrap()
            .via_stack
            .as_ref()
            .unwrap()
            .front_post_machining
            .as_ref()
            .unwrap()
            .mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );
    assert_eq!(
        classes[0]
            .board
            .as_ref()
            .unwrap()
            .microvia_stack
            .as_ref()
            .unwrap()
            .back_post_machining
            .as_ref()
            .unwrap()
            .mode,
        board::ViaDrillPostMachiningMode::VdpmCountersink as i32
    );

    let effective = client.get_effective_net_classes_in(board_doc).unwrap();
    assert!(effective.contains_key("GND"));
    assert_eq!(effective["GND"].name, "Power");
}

#[test]
fn kicad11_distance_angle_post_machining_is_untouched() {
    let held = pm_captured();
    let plain_bytes = pm_via_raw(&held, PM_PLAIN_VIA_ID);
    let mut via = board::Via::decode(plain_bytes.value.as_slice()).unwrap();
    via.pad_stack.as_mut().unwrap().front_post_machining = Some(board::PostMachiningProperties {
        mode: board::ViaDrillPostMachiningMode::VdpmCounterbore as i32,
        size: Some(kiapi::common::types::Distance {
            value_nm: 1_600_000,
        }),
        depth: Some(kiapi::common::types::Distance { value_nm: 500_000 }),
        angle: Some(kiapi::common::types::Angle {
            value_degrees: 90.0,
        }),
    });
    let k11_via = builders::pack_any(&via, "kiapi.board.types.Via");
    let (mock, _) = kicad_holding(vec![k11_via]);
    let client = KiCadIpcClient::new(&mock.url);
    let items = client
        .get_items_of_types_in(doc_for(PM_BOARD), &[KiCadObjectType::KotPcbVia])
        .unwrap();
    let decoded = board::Via::decode(items[0].value.as_slice()).unwrap();
    let pm = decoded.pad_stack.unwrap().front_post_machining.unwrap();
    assert_eq!(
        pm.mode,
        board::ViaDrillPostMachiningMode::VdpmCounterbore as i32
    );
    assert_eq!(pm.size.unwrap().value_nm, 1_600_000);
    assert_eq!(pm.depth.unwrap().value_nm, 500_000);
    assert_eq!(pm.angle.unwrap().value_degrees, 90.0);
}

#[test]
fn kicad10_post_machining_mode_zero_round_trips() {
    let mut pm_bytes = Vec::new();
    prost::encoding::int32::encode(2, &1_600_000, &mut pm_bytes);
    let mut stack_bytes = Vec::new();
    prost::encoding::bytes::encode(12, &pm_bytes, &mut stack_bytes);
    let mut via =
        board::Via::decode(pm_via_raw(&pm_captured(), PM_PLAIN_VIA_ID).value.as_slice()).unwrap();
    via.pad_stack = None;
    let mut via_bytes = via.encode_to_vec();
    prost::encoding::bytes::encode(3, &stack_bytes, &mut via_bytes);
    let raw_via = prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.Via".into(),
        value: via_bytes,
    };

    let (mock, sent) = kicad_holding(vec![raw_via]);
    let client = KiCadIpcClient::new(&mock.url);
    let items = client
        .get_items_of_types_in(doc_for(PM_BOARD), &[KiCadObjectType::KotPcbVia])
        .unwrap();
    let mut decoded = board::Via::decode(items[0].value.as_slice()).unwrap();
    assert!(
        decoded
            .pad_stack
            .as_ref()
            .unwrap()
            .front_post_machining
            .is_some()
    );
    decoded.position = Some(builders::vec2(116.0, 101.0));
    client
        .update_items_in(
            doc_for(PM_BOARD),
            vec![builders::pack_any(&decoded, "kiapi.board.types.Via")],
        )
        .unwrap();
    let updated = sent.lock().unwrap().pop().unwrap();
    assert_eq!(raw_post_machining(&updated.value, 3, 12), pm_bytes);
}

#[test]
fn corrupt_kicad10_post_machining_fails_closed() {
    let base =
        board::Via::decode(pm_via_raw(&pm_captured(), PM_PLAIN_VIA_ID).value.as_slice()).unwrap();
    for (field, wire, corrupt) in [
        // Wrong wire types (64-bit / 32-bit) must not be stripped as KiCad 10 varints.
        (
            2u32,
            prost::encoding::WireType::SixtyFourBit,
            [0u8; 8].as_slice(),
        ),
        (
            3u32,
            prost::encoding::WireType::ThirtyTwoBit,
            [0u8; 4].as_slice(),
        ),
        (
            4u32,
            prost::encoding::WireType::ThirtyTwoBit,
            [0u8; 4].as_slice(),
        ),
        // Corrupt length-delimited Distance / Angle messages must fail closed.
        (
            2u32,
            prost::encoding::WireType::LengthDelimited,
            b"\xff".as_slice(),
        ),
        (
            3u32,
            prost::encoding::WireType::LengthDelimited,
            b"\xff".as_slice(),
        ),
        (
            4u32,
            prost::encoding::WireType::LengthDelimited,
            b"\x08\x01".as_slice(),
        ),
    ] {
        let mut pm_bytes = Vec::new();
        prost::encoding::encode_key(field, wire, &mut pm_bytes);
        if wire == prost::encoding::WireType::LengthDelimited {
            prost::encoding::encode_varint(corrupt.len() as u64, &mut pm_bytes);
        }
        pm_bytes.extend_from_slice(corrupt);
        let mut stack_bytes = Vec::new();
        prost::encoding::bytes::encode(12, &pm_bytes, &mut stack_bytes);
        let mut via = base.clone();
        via.pad_stack = None;
        let mut via_bytes = via.encode_to_vec();
        prost::encoding::bytes::encode(3, &stack_bytes, &mut via_bytes);
        let raw_via = prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Via".into(),
            value: via_bytes,
        };
        let (mock, _) = kicad_holding(vec![raw_via]);
        let client = KiCadIpcClient::new(&mock.url);
        let items = client
            .get_items_of_types_in(doc_for(PM_BOARD), &[KiCadObjectType::KotPcbVia])
            .unwrap();
        assert!(
            board::Via::decode(items[0].value.as_slice()).is_err(),
            "corrupt field {field} ({wire:?}, {corrupt:?}) must fail closed"
        );
    }
}

/// Captures `post_machined_via_kicad11.ipc.bin` from a running KiCad 11 when
/// `COPPERPOUR_CAPTURE_IPC_FIXTURE` is set, then moves the post-machined vias
/// and `J1` and checks that KiCad's board text preserves their post-machining
/// blocks, for copies of the vias and for the vias put back after a deletion
/// too (#2077).
#[test]
#[ignore = "requires KiCad 11 with a copy of post_machined_via_kicad11.kicad_pcb open"]
fn kicad_11_keeps_post_machining_after_live_updates() {
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let client = KiCadIpcClient::new(socket);
    let document = client.get_open_documents().unwrap().remove(0);
    let items = client
        .get_items_of_types_in(
            document.clone(),
            &[KiCadObjectType::KotPcbVia, KiCadObjectType::KotPcbFootprint],
        )
        .unwrap();
    if std::env::var("COPPERPOUR_CAPTURE_IPC_FIXTURE").is_ok() {
        // Capture raw bytes directly from the socket via a separate raw request
        // so the fixture holds KiCad 11's unstripped PostMachiningProperties.
        let req = kiapi::common::ApiRequest {
            header: Some(kiapi::common::ApiRequestHeader {
                kicad_token: String::new(),
                client_name: "capture".into(),
            }),
            message: Some(builders::pack_any(
                &commands::GetItems {
                    header: Some(kiapi::common::types::ItemHeader {
                        document: Some(document.clone()),
                        container: None,
                        field_mask: None,
                    }),
                    types: vec![
                        KiCadObjectType::KotPcbVia as i32,
                        KiCadObjectType::KotPcbFootprint as i32,
                    ],
                },
                "kiapi.common.commands.GetItems",
            )),
        };
        let sock = nng::Socket::new(nng::Protocol::Req0).unwrap();
        let socket_env = std::env::var("KICAD_API_SOCKET").unwrap();
        let url = if socket_env.contains("://") {
            socket_env
        } else {
            format!("ipc://{socket_env}")
        };
        sock.dial(&url).unwrap();
        sock.send(req.encode_to_vec().as_slice()).unwrap();
        let raw = sock.recv().unwrap();
        let resp = kiapi::common::ApiResponse::decode(raw.as_slice()).unwrap();
        let raw_items = commands::GetItemsResponse::decode(resp.message.unwrap().value.as_slice())
            .unwrap()
            .items;
        capture_items(&raw_items, "post_machined_via_kicad11.ipc.bin");
    }

    let pm_blocks = |text: &str| {
        [
            "front_post_machining counterbore",
            "back_post_machining countersink",
            "(size 1.6)",
            "(depth 0.5)",
            "(size 1.8)",
            "(depth 0.6)",
            "(angle 90)",
            "(size 2)",
            "(depth 0.4)",
        ]
        .map(|needle| text.matches(needle).count())
    };
    let before = client
        .save_verified_board_snapshot_in(document.clone())
        .unwrap();
    assert_eq!(pm_blocks(&before), [2, 1, 1, 1, 1, 1, 1, 1, 1]);

    let mut moved_vias = Vec::new();
    for item in &items {
        if builders::any_is(item, "kiapi.board.types.Via") {
            let mut via = board::Via::decode(item.value.as_slice()).unwrap();
            let id = via.id.as_ref().unwrap().value.as_str();
            if id == PM_FRONT_VIA_ID || id == PM_BACK_VIA_ID {
                let p = via.position.unwrap();
                via.position = Some(kiapi::common::types::Vector2 {
                    x_nm: p.x_nm,
                    y_nm: p.y_nm + 1_000_000,
                });
                moved_vias.push(builders::pack_any(&via, "kiapi.board.types.Via"));
            }
        }
    }
    assert_eq!(moved_vias.len(), 2);
    client
        .run_commit("Move post-machined vias", |c| {
            c.update_items_in(document.clone(), moved_vias)
        })
        .unwrap();
    client.move_footprint("J1", 96.0, 101.0).unwrap();

    let after = client
        .save_verified_board_snapshot_in(document.clone())
        .unwrap();
    assert_eq!(pm_blocks(&after), pm_blocks(&before));

    // Copies of both vias, as `repeat_layout` and `copy_routing_pattern` send
    // them, and both put back after a deletion, as `apply_copper` does.
    let vias = [PM_FRONT_VIA_ID, PM_BACK_VIA_ID].map(String::from);
    let held = client.get_items_by_id_in(document.clone(), &vias).unwrap();
    let completed = |copied: bool| {
        let complete = |item: &prost_types::Any| {
            let mut via = board::Via::decode(item.value.as_slice()).unwrap();
            let id = via.id.clone().unwrap().value;
            if copied {
                via.id = None;
                via.position.as_mut().unwrap().y_nm += 5_000_000;
            }
            let mut item = builders::pack_any(&via, "kiapi.board.types.Via");
            client.keep_unread_fields_of(&id, &mut item).unwrap();
            item
        };
        held.iter().map(complete).collect::<Vec<_>>()
    };
    let (copies, put_back) = (completed(true), completed(false));
    client
        .create_copper_in(document.clone(), "Copy vias", copies)
        .unwrap();
    client
        .run_commit("Delete vias", |c| {
            c.delete_items_in(document.clone(), vias.to_vec())
        })
        .unwrap();
    client
        .run_commit("Put vias back", |c| {
            c.create_items_in(document.clone(), put_back)
        })
        .unwrap();
    let after = client.save_verified_board_snapshot_in(document).unwrap();
    assert_eq!(pm_blocks(&after), [3, 2, 2, 2, 2, 2, 2, 1, 1]);
}
