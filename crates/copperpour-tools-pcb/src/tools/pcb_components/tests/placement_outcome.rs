//! What `place_component` answers when something fails after KiCad has already
//! created the footprint (#1925), served against a KiCad double.

use super::library_ipc::{C_0603, capacitor_fixture, flip_mock_footprints};
use super::*;
use crate::test_support::RecordingCaptureSink;
use crate::tools::pcb_board::board_mock::{
    ItemStore, item_responder, spawn_kicad_holding_board_with_reply_override,
};
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi;
use kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Replaces KiCad's answer to one command: the `nth` `command` after the last
/// `after`, or every one of them when `nth` is 0.
#[derive(Clone, Copy)]
struct Fault {
    after: &'static str,
    command: &'static str,
    nth: usize,
    answer: fn(&ItemStore) -> ApiResponse,
}

fn status(code: ApiStatusCode, error: &str, message: Option<prost_types::Any>) -> ApiResponse {
    ApiResponse {
        status: Some(ApiResponseStatus {
            status: code as i32,
            error_message: error.to_string(),
        }),
        header: None,
        message,
    }
}

fn refused(_: &ItemStore) -> ApiResponse {
    status(ApiStatusCode::AsBadRequest, "KiCad says no", None)
}

fn kept_by_kicad(_: &ItemStore) -> ApiResponse {
    status(ApiStatusCode::AsBadRequest, "KiCad keeps it", None)
}

/// A reply that does not say what became of the command, as after a timeout.
fn without_status(_: &ItemStore) -> ApiResponse {
    ApiResponse::default()
}

fn unhandled(_: &ItemStore) -> ApiResponse {
    status(ApiStatusCode::AsUnhandled, "no handler", None)
}

/// An answer of another command, which no reader takes for its own.
fn garbled(_: &ItemStore) -> ApiResponse {
    let other = pack_any(
        &kiapi::common::commands::EndCommitResponse {},
        "kiapi.common.commands.EndCommitResponse",
    );
    status(ApiStatusCode::AsOk, "", Some(other))
}

fn listing(items: Vec<prost_types::Any>) -> ApiResponse {
    let list = pack_any(
        &kiapi::common::commands::GetItemsResponse {
            header: None,
            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
            items,
        },
        "kiapi.common.commands.GetItemsResponse",
    );
    status(ApiStatusCode::AsOk, "", Some(list))
}

fn no_footprints(_: &ItemStore) -> ApiResponse {
    listing(vec![])
}

/// The footprint as `reference`, and before it another one without 3D models
/// that carries `C1`.
fn beside_another_c1(held: &ItemStore, reference: &str) -> ApiResponse {
    let own =
        kiapi::board::types::FootprintInstance::decode(held.items[0].value.as_slice()).unwrap();
    let mut other = own.clone();
    other.id.as_mut().unwrap().value = "other".to_string();
    other.definition.as_mut().unwrap().items.clear();
    let mut own = own;
    let text = own.reference_field.as_mut().unwrap().text.as_mut();
    text.unwrap().text.as_mut().unwrap().text = reference.to_string();
    listing(
        [other, own]
            .iter()
            .map(|footprint| pack_any(footprint, "kiapi.board.types.FootprintInstance"))
            .collect(),
    )
}

fn listed_twice(held: &ItemStore) -> ApiResponse {
    beside_another_c1(held, "C1")
}

/// The footprint renamed, and its reference on another one.
fn reference_taken(held: &ItemStore) -> ApiResponse {
    beside_another_c1(held, "C9")
}

fn still_on_the_front(held: &ItemStore) -> ApiResponse {
    let mut footprint =
        kiapi::board::types::FootprintInstance::decode(held.items[0].value.as_slice()).unwrap();
    footprint.layer = kiapi::board::types::BoardLayer::BlFCu as i32;
    listing(vec![pack_any(
        &footprint,
        "kiapi.board.types.FootprintInstance",
    )])
}

struct Placed {
    is_error: bool,
    body: serde_json::Value,
    /// The side of each footprint KiCad holds afterwards.
    sides: Vec<kiapi::board::types::BoardLayer>,
    reports: usize,
}

/// Serve one `place_component` of `C1` on `layer` against a KiCad that answers
/// as `faults` say.
async fn place(layer: &str, faults: Vec<Fault>) -> Placed {
    place_from(C_0603, layer, faults).await
}

/// As [`place`], with `source` as the library's footprint.
async fn place_from(source: &str, layer: &str, faults: Vec<Fault>) -> Placed {
    crate::test_support::without_kicad_profile();
    let dir = tempfile::tempdir().unwrap();
    let board = capacitor_fixture(dir.path(), source);
    let before = std::fs::read_to_string(&board).unwrap();
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let held = store.clone();
    let seen: Mutex<HashMap<(&'static str, &'static str), usize>> = Mutex::default();
    let server = spawn_kicad_holding_board_with_reply_override(
        &board,
        vec![],
        move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            let mut seen = seen.lock().unwrap();
            for ((_, command), count) in seen.iter_mut() {
                if name == *command {
                    *count += 1;
                }
            }
            let answer = faults
                .iter()
                .find(|fault| {
                    let count = seen.get(&(fault.after, fault.command));
                    name == fault.command
                        && count.is_some_and(|count| fault.nth == 0 || *count == fault.nth)
                })
                .map(|fault| (fault.answer)(&held.lock().unwrap()));
            for fault in faults.iter().filter(|fault| name == fault.after) {
                seen.insert((fault.after, fault.command), 0);
            }
            answer
        },
        item_responder(
            vec![],
            store.clone(),
            |_| {},
            |command, held| {
                command
                    .type_url
                    .ends_with("FlipItems")
                    .then(|| flip_mock_footprints(command, held))
            },
        ),
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reporter = RecordingCaptureSink::install(&handler);
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "place_component", "arguments": {
                "board": board, "footprint": "Capacitor_SMD:C_0603_1608Metric",
                "reference": "C1", "x": 50.0, "y": 60.0, "layer": layer
            }}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "a live placement never touches the board file"
    );
    let held = store.lock().unwrap();
    assert_eq!(held.creates, 1, "KiCad created the footprint");
    Placed {
        is_error: reply["isError"].as_bool().unwrap_or(false),
        body: serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap(),
        sides: held
            .items
            .iter()
            .map(|item| {
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
                    .unwrap()
                    .layer()
            })
            .collect(),
        reports: reporter.captured().len(),
    }
}

const FRONT: kiapi::board::types::BoardLayer = kiapi::board::types::BoardLayer::BlFCu;
const BACK: kiapi::board::types::BoardLayer = kiapi::board::types::BoardLayer::BlBCu;

/// The placement's own read-back confirmed the footprint, so a failed read of
/// its 3D models is a warning, never "The placement was not written".
#[tokio::test]
async fn a_failed_model_read_does_not_undo_a_confirmed_placement() {
    // Reads after `CreateItems`: 1 the placement's read-back, 2 the models.
    // After `FlipItems`: 1 the flip's read-back, 2 the footprint, 3 the models.
    for (layer, after, command, nth, answer, cause) in [
        (
            "F.Cu",
            "CreateItems",
            "GetItems",
            2,
            garbled as fn(&ItemStore) -> _,
            "unexpected GetItems response type",
        ),
        (
            "F.Cu",
            "CreateItems",
            "GetItems",
            2,
            refused,
            "KiCad says no",
        ),
        (
            "F.Cu",
            "CreateItems",
            "GetItems",
            2,
            without_status,
            "missing its status",
        ),
        (
            "F.Cu",
            "CreateItems",
            "GetOpenDocuments",
            1,
            refused,
            "KiCad says no",
        ),
        (
            "B.Cu",
            "FlipItems",
            "GetItems",
            3,
            garbled,
            "unexpected GetItems response type",
        ),
    ] {
        let case = format!("{layer}, {command} {nth} after {after}, {cause}");
        let placed = place(
            layer,
            vec![Fault {
                after,
                command,
                nth,
                answer,
            }],
        )
        .await;
        let body = &placed.body;
        assert!(!placed.is_error, "{case}: {body}");
        assert_eq!(body["placed"], "C1", "{case}: {body}");
        assert_eq!(body["kiid"], "created-1", "{case}: {body}");
        assert_eq!(body["layer"], layer, "{case}: {body}");
        assert_eq!(body.get("models"), Some(&json!(null)), "{case}: {body}");
        let warning = body["warning"].as_str().unwrap_or_default();
        assert!(
            warning.starts_with("C1 was placed, but its 3D models could not be read back"),
            "{case}: {body}"
        );
        assert!(warning.contains(cause), "{case}: {body}");
        assert!(!warning.contains("Do not retry"), "{case}: {body}");
        let side = if layer == "F.Cu" { FRONT } else { BACK };
        assert_eq!(placed.sides, [side], "{case}");
        assert_eq!(placed.reports, 0, "{case}");
    }
}

/// A model read that succeeds, and shows that the footprint is gone, is not a
/// failed read: the placement no longer holds.
#[tokio::test]
async fn a_footprint_gone_by_the_model_read_is_uncertain() {
    for (layer, after, nth) in [("F.Cu", "CreateItems", 2), ("B.Cu", "FlipItems", 3)] {
        let fault = Fault {
            after,
            command: "GetItems",
            nth,
            answer: no_footprints,
        };
        let placed = place(layer, vec![fault]).await;
        assert_uncertain(layer, &placed, &["no longer lists it"]);
    }
}

/// The models are those of the footprint this call created, even when another
/// one carries its reference by the time of the read.
#[tokio::test]
async fn the_models_are_read_by_the_footprints_kiid() {
    let own = place("F.Cu", vec![]).await.body["models"].clone();
    assert_eq!(own.as_array().map(Vec::len), Some(1), "{own}");
    for (layer, after, nth) in [("F.Cu", "CreateItems", 2), ("B.Cu", "FlipItems", 3)] {
        for answer in [listed_twice as fn(&ItemStore) -> _, reference_taken] {
            let fault = Fault {
                after,
                command: "GetItems",
                nth,
                answer,
            };
            let placed = place(layer, vec![fault]).await;
            let body = &placed.body;
            assert!(!placed.is_error, "{layer}: {body}");
            assert_eq!(body["kiid"], "created-1", "{layer}: {body}");
            assert_eq!(body["models"], own, "{layer}: {body}");
            assert_eq!(body.get("warning"), None, "{layer}: {body}");
        }
    }
}

/// The model warning joins the one about library fields; neither replaces the
/// other.
#[tokio::test]
async fn an_unread_model_list_keeps_the_library_field_warning() {
    let twice = C_0603.replacen(
        "(property \"Value\"",
        "(property \"Reference\" \"REF**\" (at 0 0 0) (layer \"F.SilkS\"))\n\t(property \"Value\"",
        1,
    );
    let fault = Fault {
        after: "CreateItems",
        command: "GetItems",
        nth: 2,
        answer: refused,
    };
    let placed = place_from(&twice, "F.Cu", vec![fault]).await;
    let warning = placed.body["warning"].as_str().unwrap();
    assert!(
        warning.contains("library properties could not be read"),
        "{warning}"
    );
    assert!(
        warning.contains(". C1 was placed, but its 3D models"),
        "{warning}"
    );
}

#[track_caller]
fn assert_uncertain(case: &str, placed: &Placed, causes: &[&str]) {
    let body = &placed.body;
    assert!(placed.is_error, "{case}: {body}");
    let error = &body["error"];
    assert_eq!(
        error["kind"], "mutation_outcome_uncertain",
        "{case}: {body}"
    );
    assert_eq!(error["operation"], "place_component", "{case}: {body}");
    assert_eq!(error["path"], "C1 (created-1)", "{case}: {body}");
    let message = body["message"].as_str().unwrap();
    assert!(!message.contains("not written"), "{case}: {body}");
    assert_eq!(body["recovery"]["retry_safe"], false, "{case}: {body}");
    for cause in causes {
        assert!(
            error["reason"].as_str().unwrap().contains(cause),
            "{case}: {cause}: {body}"
        );
        assert!(message.contains(cause), "{case}: {cause}: {body}");
    }
    assert_eq!(
        placed.reports, 1,
        "{case}: an uncertain outcome is reported"
    );
}

#[tokio::test]
async fn a_flipped_footprint_that_does_not_read_back_is_uncertain() {
    // Reads after `FlipItems`: 1 the flip's own read-back, 2 the footprint.
    for (nth, answer, cause) in [
        (1, garbled as fn(&ItemStore) -> _, "IRS_UNKNOWN"),
        (1, refused, "KiCad says no"),
        (1, no_footprints, "lists 0 footprints"),
        (1, still_on_the_front, "reports layer 'F.Cu'"),
        (2, garbled, "IRS_UNKNOWN"),
        (2, refused, "KiCad says no"),
        (2, without_status, "missing its status"),
        (2, no_footprints, "missing from the read-back"),
        (2, still_on_the_front, "it reads back on F.Cu"),
    ] {
        let case = format!("read {nth}: {cause}");
        let fault = Fault {
            after: "FlipItems",
            command: "GetItems",
            nth,
            answer,
        };
        let placed = place("B.Cu", vec![fault]).await;
        assert_uncertain(
            &case,
            &placed,
            &["flipping footprint 'C1' to B.Cu, but", cause],
        );
        assert!(
            !placed.body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("Do not retry"),
            "{case}: {}",
            placed.body
        );
        assert_eq!(placed.sides, [BACK], "{case}");
    }
}

/// The answer is about the footprint this call created, even when another one
/// carries its reference by the time of the flip or of the read-back.
#[tokio::test]
async fn a_footprint_is_flipped_and_read_back_by_its_kiid() {
    for (after, nth) in [("CreateItems", 2), ("FlipItems", 2)] {
        let fault = Fault {
            after,
            command: "GetItems",
            nth,
            answer: listed_twice,
        };
        let placed = place("B.Cu", vec![fault]).await;
        let body = &placed.body;
        assert!(!placed.is_error, "{after}: {body}");
        assert_eq!(body["kiid"], "created-1", "{after}: {body}");
        assert_eq!(placed.sides, [BACK], "{after}");
    }
}

/// When the flip fails, the footprint this call created is the one removed,
/// even when another one carries its reference by then.
#[tokio::test]
async fn a_footprint_is_removed_by_its_kiid() {
    for answer in [listed_twice as fn(&ItemStore) -> _, reference_taken] {
        let flip = Fault {
            after: "CreateItems",
            command: "FlipItems",
            nth: 1,
            answer: refused,
        };
        let before_removal = Fault {
            after: "FlipItems",
            command: "GetItems",
            nth: 1,
            answer,
        };
        let placed = place("B.Cu", vec![flip, before_removal]).await;
        let body = &placed.body;
        assert!(placed.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("was removed again"), "{body}");
        assert!(placed.sides.is_empty(), "{body}");
    }
}

/// Flips that KiCad or the lookup before them refuses, with the removal of the
/// new footprint confirmed and not.
#[tokio::test]
async fn a_failed_flip_is_a_refusal_only_when_the_removal_is_confirmed() {
    let flip = |answer| Fault {
        after: "CreateItems",
        command: "FlipItems",
        nth: 1,
        answer,
    };
    let read = |answer| Fault {
        after: "CreateItems",
        command: "GetItems",
        nth: 2,
        answer,
    };
    let refusal = "The footprint created on F.Cu was removed again.";
    let failures = [
        (flip(refused), "handler_error", "KiCad says no", refusal),
        (
            flip(unhandled),
            "unsupported_capability",
            "or newer",
            refusal,
        ),
        (
            read(reference_taken),
            "stale_target",
            "was refused: Footprint KIID 'created-1' currently has reference 'C9'",
            refusal,
        ),
        (
            read(no_footprints),
            "stale_target",
            "was refused: No placed footprint on the board has KIID 'created-1'",
            refusal,
        ),
    ];
    for (failure, kind, cause, note) in failures {
        let removed = place("B.Cu", vec![failure]).await;
        let body = &removed.body;
        assert!(removed.is_error, "{cause}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{cause}: {body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(cause), "{body}");
        assert!(message.contains(note), "{body}");
        assert!(removed.sides.is_empty(), "{cause}");

        let kept = Fault {
            after: "CreateItems",
            command: "DeleteItems",
            nth: 0,
            answer: kept_by_kicad,
        };
        let placed = place("B.Cu", vec![failure, kept]).await;
        assert_uncertain(
            cause,
            &placed,
            &[
                cause,
                "Removing the footprint created on F.Cu could not be confirmed: ",
                "KiCad keeps it",
            ],
        );
        assert_eq!(placed.sides, [FRONT], "{cause}");
    }
}

/// The removal reads the board before it deletes. When that read fails, or
/// shows no footprint while the flip's commit is unresolved, nothing confirms
/// that the footprint is gone.
#[tokio::test]
async fn an_unconfirmed_read_before_the_removal_is_uncertain() {
    for (flip, read, cause) in [
        (
            refused as fn(&ItemStore) -> _,
            kept_by_kicad as fn(&ItemStore) -> _,
            "KiCad keeps it",
        ),
        (without_status, no_footprints, "is unresolved"),
    ] {
        let flip = Fault {
            after: "CreateItems",
            command: "FlipItems",
            nth: 1,
            answer: flip,
        };
        let read = Fault {
            after: "FlipItems",
            command: "GetItems",
            nth: 1,
            answer: read,
        };
        let placed = place("B.Cu", vec![flip, read]).await;
        assert_uncertain(
            cause,
            &placed,
            &[
                "Removing the footprint created on F.Cu could not be confirmed: ",
                cause,
            ],
        );
        assert_eq!(placed.sides, [FRONT], "{cause}");
    }
}

/// A footprint that is off the board before the flip needs no removal, and
/// nothing about it is uncertain.
#[tokio::test]
async fn a_footprint_gone_before_the_flip_is_a_refusal() {
    let gone = |nth| Fault {
        after: "CreateItems",
        command: "GetItems",
        nth,
        answer: no_footprints,
    };
    let placed = place("B.Cu", vec![gone(2), gone(3)]).await;
    let body = &placed.body;
    assert!(placed.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(body["error"]["target"], "created-1", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("is no longer on the board"), "{body}");
    assert!(!message.contains("removed again"), "{body}");
    assert_eq!(placed.reports, 0, "{body}");
}

/// A flip whose outcome KiCad does not say leaves its commit open, so the
/// footprint cannot be removed either.
#[tokio::test]
async fn a_flip_without_an_outcome_is_uncertain() {
    let fault = Fault {
        after: "CreateItems",
        command: "FlipItems",
        nth: 1,
        answer: without_status,
    };
    let placed = place("B.Cu", vec![fault]).await;
    assert_uncertain(
        "FlipItems without a status",
        &placed,
        &[
            "missing its status",
            "previous KiCad commit mock-commit is unresolved",
        ],
    );
    assert_eq!(placed.sides, [FRONT]);
}
