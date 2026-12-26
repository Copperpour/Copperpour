//! Fields only KiCad 11 has survive a live update, or stop it (#1899).
//!
//! `fixtures/kicad11_only_fields.README.md` and
//! `fixtures/negative_zero_model.README.md` describe the boards and KiCad
//! 11.0.0-rc1's `GetItems` answers for them, which these tests replay. The
//! capture of `fixtures/extruded_body_kicad11.README.md` is written here and
//! replayed in `copperpour-core`.

mod mock_kicad;

use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{KiCadIpcClient, PreflightRefusal, builders};
use kiapi::board::types as board;
use kiapi::common::commands;
use kiapi::common::types::KiCadObjectType;
use mock_kicad::{MockKicad, doc_for, ok_response, reply_with, spawn_mock};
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
    decode_capture(include_bytes!("fixtures/kicad11_only_fields.ipc.bin"))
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
fn every_item_type_goes_back_with_the_fields_decoding_drops() {
    let held = captured();
    let (mock, sent) = kicad_holding(held.clone());
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();

    for item in &held {
        let update = unchanged(item);
        let name = builders::any_type_name(item);
        // Otherwise the case shows nothing.
        assert!(
            update.value.len() < item.value.len(),
            "{name} loses nothing"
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
        refusal.reason.contains("footprint 'R2'")
            && refusal
                .reason
                .contains("field 1.10 of kiapi.board.types.BoardGraphicShape"),
        "{refusal}"
    );
    assert!(sent.lock().unwrap().is_empty());
}

/// Library updates and graphic edits send a footprint without a child it had.
#[test]
fn an_update_that_drops_a_child_with_unread_data_is_refused() {
    let held = captured();
    let (mock, sent) = kicad_holding(held.clone());
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();
    let without = |reference: &str, child: &str| {
        edited::<board::FootprintInstance>(&footprint(&held, reference), |fp| {
            let items = &mut fp.definition.as_mut().unwrap().items;
            let all = items.len();
            items.retain(|item| !builders::any_is(item, child));
            assert!(items.len() < all, "{reference} has no {child}");
        })
    };

    for reference in ["R1", "R2"] {
        let update = without(reference, "kiapi.board.types.BoardGraphicShape");
        let error = client
            .update_items_in(doc_for(BOARD), vec![update])
            .unwrap_err();
        assert!(PreflightRefusal::from_error(&error).is_some(), "{error:#}");
        assert!(sent.lock().unwrap().is_empty());
    }

    // The footprint's text holds nothing unread, so removing it is an edit
    // like any other.
    client
        .update_items_in(
            doc_for(BOARD),
            vec![without("R1", "kiapi.board.types.BoardText")],
        )
        .unwrap();
}

/// KiCad 11 sends a border stroke for every text box, so one does not make
/// the text box hold anything unread.
#[test]
fn a_footprint_text_box_with_only_its_border_stroke_can_be_removed() {
    let held = captured();
    let text_box = held
        .iter()
        .find(|item| builders::any_is(item, "kiapi.board.types.BoardTextBox"))
        .unwrap();
    let mut text_box = unchanged(text_box);
    // `border_stroke` is field 8; KiCad's own value is not needed here.
    text_box.value.extend([8 << 3 | 2, 0]);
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
/// read, with the fields decoding a footprint leaves alone.
#[test]
fn an_item_that_still_holds_its_unread_fields_does_not_get_them_twice() {
    let first_read = footprint(&captured(), "R1");
    let (mock, sent) = kicad_holding(captured());
    KiCadIpcClient::new(&mock.url)
        .move_footprint("R1", 50.0, 50.0)
        .unwrap();
    let moved = sent.lock().unwrap().pop().unwrap();
    let properties = |item: &prost_types::Any| {
        let key = b"R1 pad";
        item.value.windows(key.len()).filter(|w| w == key).count()
    };
    assert_eq!((properties(&first_read), properties(&moved)), (1, 1));
    let (mock, sent) = kicad_holding(vec![moved]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();

    client
        .update_items_in(doc_for(BOARD), vec![unchanged(&first_read)])
        .unwrap();

    assert_eq!(properties(&sent.lock().unwrap()[0]), 1);
}

/// A recovering commit runs on a client of its own.
#[test]
fn a_recovering_commit_keeps_fields_of_items_read_before_it() {
    let held = captured();
    let (mock, sent) = kicad_holding(held.clone());
    let client = KiCadIpcClient::new(&mock.url);
    client
        .get_items_of_types_in(doc_for(BOARD), &TYPES)
        .unwrap();
    let r1 = footprint(&held, "R1");
    let update = unchanged(&r1);

    client
        .run_commit_recovering_in(doc_for(BOARD), "Edit R1", |scoped| {
            scoped.update_items_in(doc_for(BOARD), vec![update])
        })
        .unwrap();

    assert_eq!(sorted(&sent.lock().unwrap()[0]), sorted(&r1));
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
    let held = decode_capture(include_bytes!("fixtures/negative_zero_model.ipc.bin"));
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
