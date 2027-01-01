//! `edit_component` against a mock KiCad holding KiCad's own report of a
//! stock `C_0603_1608Metric` (`c_0603_loaded_front_0.ipc.bin`).

use super::*;
use copperpour_ipc::proto::kiapi;
use std::sync::{Arc, Mutex};

const C_0603: &[u8] =
    include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_front_0.ipc.bin");

#[test]
fn edit_component_describes_the_unit_mapping_risk() {
    let tool = tools()
        .into_iter()
        .find(|tool| tool.name == "edit_component")
        .unwrap();
    assert!(
        tool.description
            .contains("drop symbol-unit mappings on KiCad 10.0–10.0.7")
    );
    assert!(tool.description.contains("Troubleshooting"));
}

/// What the mock does with an `UpdateItems`.
#[derive(Clone, Copy, PartialEq)]
enum Kicad {
    /// Stores the footprint it was sent.
    Keeps,
    /// Answers OK but keeps the flags it held, as a KiCad that ignored
    /// the attributes would.
    IgnoresFlags,
    /// Answers OK but keeps the lock it held.
    IgnoresLock,
    /// Answers OK but keeps the reference it held.
    IgnoresReference,
    /// Holds every footprint in one locked group.
    LocksGroup,
    /// Refuses the update and stores nothing.
    Refuses,
    /// Times out on the update and stores nothing, which explains nothing.
    TimesOut,
    /// Lists the footprint twice, as a board with a repeated reference.
    ListsTwice,
    MissingItemsResponse,
    WrongItemsResponse,
    UnreadableFootprint,
    RefusesItemsRequest,
    RefusesItemUpdate,
}

#[derive(Default)]
struct Sent {
    commands: Vec<String>,
    begins: usize,
    updates: Vec<kiapi::board::types::FootprintInstance>,
    /// Each board command in order, with the document its header named.
    named: Vec<(
        &'static str,
        Option<kiapi::common::types::DocumentSpecifier>,
    )>,
}

/// The board the mock holds open, as its `GetOpenDocuments` reports it.
fn open_board(board: &str) -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        project: None,
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::BoardFilename(board.to_string()),
        ),
    }
}

/// The command and the document named by a request that carries an
/// `ItemHeader`, or `None` for one that names no document.
fn named_document(
    command: &prost_types::Any,
) -> Option<(
    &'static str,
    Option<kiapi::common::types::DocumentSpecifier>,
)> {
    use kiapi::common::commands as c;
    let bytes = command.value.as_slice();
    let url = command.type_url.as_str();
    let (name, header) = if url.ends_with(".GetItems") {
        ("GetItems", c::GetItems::decode(bytes).unwrap().header)
    } else if url.ends_with(".BeginCommit") {
        ("BeginCommit", c::BeginCommit::decode(bytes).unwrap().header)
    } else if url.ends_with(".UpdateItems") {
        ("UpdateItems", c::UpdateItems::decode(bytes).unwrap().header)
    } else if url.ends_with(".EndCommit") {
        ("EndCommit", c::EndCommit::decode(bytes).unwrap().header)
    } else {
        return None;
    };
    Some((name, header.and_then(|header| header.document)))
}

/// Every board command named the board the call passed.
fn assert_named_the_board(sent: &Sent, board: &str) {
    let open = open_board(board);
    for (command, document) in &sent.named {
        assert_eq!(
            document.as_ref(),
            Some(&open),
            "{command} named another document than the board"
        );
    }
}

fn c_0603(linked: bool) -> kiapi::board::types::FootprintInstance {
    let mut footprint = kiapi::board::types::FootprintInstance::decode(C_0603).unwrap();
    if linked {
        footprint.symbol_path = Some(kiapi::common::types::SheetPath {
            path: vec![kiapi::common::types::Kiid {
                value: "11111111-1111-1111-1111-111111111111".to_string(),
            }],
            path_human_readable: String::new(),
        });
    }
    footprint
}

fn ok(message: Option<prost_types::Any>) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message,
    }
}

fn bad_request(error_message: String) -> kiapi::common::ApiResponse {
    failed(kiapi::common::ApiStatusCode::AsBadRequest, error_message)
}

fn failed(
    status: kiapi::common::ApiStatusCode,
    error_message: String,
) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message,
        }),
        header: None,
        message: None,
    }
}

fn spawn(
    board: &Path,
    footprint: kiapi::board::types::FootprintInstance,
    kicad: Kicad,
) -> (crate::test_support::MockIpcServer, Arc<Mutex<Sent>>) {
    spawn_many(board, vec![footprint], kicad)
}

fn spawn_many(
    board: &Path,
    footprints: Vec<kiapi::board::types::FootprintInstance>,
    kicad: Kicad,
) -> (crate::test_support::MockIpcServer, Arc<Mutex<Sent>>) {
    use copperpour_ipc::builders::pack_any;

    let open = open_board(&board.to_string_lossy());
    let held = Mutex::new(footprints);
    let sent = Arc::new(Mutex::new(Sent::default()));
    let record = sent.clone();
    let server = crate::test_support::MockIpcServer::spawn("edit-component", move |request| {
        let command = request.message.expect("a command");
        let url = command.type_url.as_str();
        record
            .lock()
            .unwrap()
            .commands
            .push(url.rsplit('.').next().unwrap_or(url).to_owned());
        // KiCad 10.0.8 refuses a request for a board it does not have open
        // (`API_HANDLER_EDITOR::validateItemHeaderDocument`).
        if let Some((name, document)) = named_document(&command) {
            record.lock().unwrap().named.push((name, document.clone()));
            if document.as_ref() != Some(&open) {
                return bad_request(format!("the requested document {document:?} is not open"));
            }
        }
        if url.ends_with("GetOpenDocuments") {
            ok(Some(pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![open.clone()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )))
        } else if url.ends_with("GetItems") {
            if kicad == Kicad::MissingItemsResponse {
                return ok(None);
            }
            if kicad == Kicad::WrongItemsResponse {
                return ok(Some(pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        ..Default::default()
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                )));
            }
            let request =
                kiapi::common::commands::GetItems::decode(command.value.as_slice()).unwrap();
            let groups = kiapi::common::types::KiCadObjectType::KotPcbGroup as i32;
            let items = if request.types == [groups] {
                let group = kiapi::board::types::Group {
                    id: Some(kiapi::common::types::Kiid { value: "g1".into() }),
                    name: "CAPS".into(),
                    items: held
                        .lock()
                        .unwrap()
                        .iter()
                        .filter_map(|footprint| footprint.id.clone())
                        .collect(),
                    locked: kiapi::common::types::LockedState::LsLocked as i32,
                    ..Default::default()
                };
                (kicad == Kicad::LocksGroup)
                    .then(|| pack_any(&group, "kiapi.board.types.Group"))
                    .into_iter()
                    .collect()
            } else if kicad == Kicad::UnreadableFootprint {
                vec![prost_types::Any {
                    type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".into(),
                    value: vec![0xff],
                }]
            } else {
                let held = held.lock().unwrap();
                let packed: Vec<_> = held
                    .iter()
                    .map(|fp| pack_any(fp, "kiapi.board.types.FootprintInstance"))
                    .collect();
                if kicad == Kicad::ListsTwice {
                    let mut doubled = packed.clone();
                    doubled.extend(packed);
                    doubled
                } else {
                    packed
                }
            };
            ok(Some(pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: if kicad == Kicad::RefusesItemsRequest {
                        kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound as i32
                    } else {
                        kiapi::common::types::ItemRequestStatus::IrsOk as i32
                    },
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            )))
        } else if url.ends_with("BeginCommit") {
            record.lock().unwrap().begins += 1;
            ok(Some(pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "commit-1".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            )))
        } else if url.ends_with("UpdateItems") {
            let update =
                kiapi::common::commands::UpdateItems::decode(command.value.as_slice()).unwrap();
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(update.items[0].value.as_slice())
                    .unwrap();
            record.lock().unwrap().updates.push(footprint.clone());
            if kicad == Kicad::Refuses {
                return bad_request("mock refusal".to_string());
            }
            if kicad == Kicad::TimesOut {
                let status = kiapi::common::ApiStatusCode::AsTimeout;
                return failed(status, "mock timeout".to_string());
            }
            if kicad == Kicad::RefusesItemUpdate {
                return ok(Some(pack_any(
                    &kiapi::common::commands::UpdateItemsResponse {
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                            status: Some(kiapi::common::commands::ItemStatus {
                                code: kiapi::common::commands::ItemStatusCode::IscInvalidData
                                    as i32,
                                error_message: "mock item refusal".into(),
                            }),
                            item: None,
                        }],
                        ..Default::default()
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                )));
            }
            let mut held = held.lock().unwrap();
            let target_id = footprint.id.as_ref().map(|id| id.value.as_str());
            let slot = held
                .iter_mut()
                .find(|existing| existing.id.as_ref().map(|id| id.value.as_str()) == target_id)
                .expect("mock holds updated footprint");
            if kicad == Kicad::IgnoresFlags {
                footprint.attributes = slot.attributes.clone();
            }
            if kicad == Kicad::IgnoresLock {
                footprint.locked = slot.locked;
            }
            if kicad == Kicad::IgnoresReference {
                footprint.reference_field = slot.reference_field.clone();
                if let (Some(def), Some(old_def)) =
                    (footprint.definition.as_mut(), slot.definition.as_ref())
                {
                    def.reference_field = old_def.reference_field.clone();
                }
            }
            *slot = footprint.clone();
            ok(Some(pack_any(
                &kiapi::common::commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                        status: Some(kiapi::common::commands::ItemStatus {
                            code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(pack_any(&footprint, "kiapi.board.types.FootprintInstance")),
                    }],
                },
                "kiapi.common.commands.UpdateItemsResponse",
            )))
        } else if url.ends_with("EndCommit") {
            ok(Some(pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )))
        } else {
            ok(crate::tools::pcb_board::board_mock::empty_saved_board(
                &command,
            ))
        }
    });
    (server, sent)
}

use copperpour_tool_api::test_support::ctx_talking_to as context;

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|content| match content {
            crate::mcp::protocol::ToolContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The commands a refused edit sends: the groups check (#701) reads the
/// board before the footprint is looked up.
const EDIT_READS: [&str; 3] = ["GetOpenDocuments", "SaveDocumentToString", "GetItems"];
/// The commands a refused call without an edit sends.
const NO_EDIT_READS: [&str; 2] = ["GetOpenDocuments", "GetItems"];

/// The refusal of a `reference` that names no single footprint.
fn bad_reference(reason: &str) -> serde_json::Value {
    json!({ "kind": "invalid_argument", "field": "reference", "reason": reason })
}

fn blocked(reason: &str) -> serde_json::Value {
    json!({ "kind": "plan_blocked", "operation": "edit_component", "reasons": [reason] })
}

fn assert_preflight(
    body: &serde_json::Value,
    error: fn(&str) -> serde_json::Value,
    reason: &str,
    sent: &Mutex<Sent>,
    commands: &[&str],
) {
    assert_eq!(sent.lock().unwrap().commands, commands);
    assert_eq!(body["message"], reason);
    assert_eq!(body["error"], error(reason), "{body}");
    let recovery = &body["recovery"];
    assert_eq!(recovery["cause"], "preflight_refusal", "{body}");
    assert_eq!(recovery["mutation_outcome"], "none");
    assert_eq!(recovery["retry_safe"], false);
    assert_eq!(recovery["evidence"]["reason"], reason);
    assert!(recovery.get("troubleshooting_url").is_none());
}

fn assert_edit_preflight(
    result: &CallToolResult,
    error: fn(&str) -> serde_json::Value,
    reason: &str,
    sent: &Mutex<Sent>,
    commands: &[&str],
) {
    assert!(result.is_error, "{}", text(result));
    assert_preflight(
        &serde_json::from_str(&text(result)).unwrap(),
        error,
        reason,
        sent,
        commands,
    );
}

/// Run `edit_component` with `arguments` (beside `board` and the
/// capture's reference) against a mock KiCad holding `footprint`.
async fn edit(
    footprint: kiapi::board::types::FootprintInstance,
    kicad: Kicad,
    arguments: serde_json::Value,
) -> (CallToolResult, Arc<Mutex<Sent>>, String) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let reference = footprint_instance_reference(&footprint);
    let (server, sent) = spawn(&board, footprint, kicad);
    let mut args = json!({ "board": board.to_string_lossy(), "reference": reference });
    for (key, value) in arguments.as_object().unwrap() {
        args[key] = value.clone();
    }
    let result = handle_edit_component(&args, &context(server.address().to_string()))
        .await
        .unwrap();
    assert_named_the_board(&sent.lock().unwrap(), &board.to_string_lossy());
    (result, sent, reference)
}

#[tokio::test]
async fn the_flags_are_set_in_one_commit_and_read_back() {
    let before = c_0603(false);
    let (result, sent, reference) = edit(
        before.clone(),
        Kicad::Keeps,
        json!({ "dnp": true, "exclude_from_bom": true, "exclude_from_pos_files": true }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "applied");
    assert_eq!(body["reference"], reference);
    assert_eq!(body["footprint"], "Capacitor_SMD:C_0603_1608Metric");
    assert_eq!(
        (
            body["dnp"].clone(),
            body["exclude_from_bom"].clone(),
            body["exclude_from_pos_files"].clone()
        ),
        (json!(true), json!(true), json!(true))
    );
    assert_eq!(
        body["changed"],
        json!(["dnp", "exclude_from_bom", "exclude_from_pos_files"])
    );
    assert_eq!(body["before"]["dnp"], false);
    assert_eq!(body["undo"], "one KiCad undo step");
    let warning = body["warning"].as_str().unwrap();
    for expected in [
        "drop symbol-unit mappings on KiCad 10.0–10.0.7.",
        "rewrite rule areas inside footprints",
        "Readback verifies neither",
        "TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit",
    ] {
        assert!(
            warning.contains(expected),
            "missing {expected:?}: {warning}"
        );
    }
    assert!(
        !warning.contains("update_pcb_from_schematic"),
        "the capture is not linked to a symbol: {body}"
    );

    let sent = sent.lock().unwrap();
    assert_eq!(sent.begins, 1, "one KiCad undo step");
    // `edit` asserted that each of these named the board the call passed.
    let commands: Vec<_> = sent.named.iter().map(|(command, _)| *command).collect();
    assert_eq!(
        commands,
        [
            "GetItems",
            "BeginCommit",
            "UpdateItems",
            "EndCommit",
            "GetItems"
        ]
    );
    assert_eq!(sent.updates.len(), 1);
    let attributes = sent.updates[0].attributes.clone().unwrap();
    assert!(attributes.do_not_populate);
    assert!(attributes.exclude_from_bill_of_materials);
    assert!(attributes.exclude_from_position_files);
    // Only the flags changed: the rest of KiCad's message went back as sent.
    let mut unchanged = sent.updates[0].clone();
    unchanged.attributes = before.attributes.clone();
    assert_eq!(unchanged, before);
}

#[tokio::test]
async fn the_value_and_a_flag_change_together() {
    let (result, sent, _) = edit(
        c_0603(false),
        Kicad::Keeps,
        json!({ "value": "1u", "dnp": true }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["value"], "1u");
    assert_eq!(body["dnp"], true);
    assert_eq!(body["changed"], json!(["value", "dnp"]));
    assert_eq!(sent.lock().unwrap().begins, 1);
}

#[tokio::test]
async fn a_request_the_footprint_already_holds_sends_nothing() {
    let (result, sent, _) = edit(
        c_0603(false),
        Kicad::Keeps,
        json!({ "dnp": false, "exclude_from_bom": false }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "unchanged");
    assert_eq!(body["changed"], json!([]));
    assert_eq!(body["warning"], serde_json::Value::Null);
    let sent = sent.lock().unwrap();
    assert_eq!((sent.begins, sent.updates.len()), (0, 0));
}

#[tokio::test]
async fn no_property_reports_the_footprint_without_a_commit() {
    let (result, sent, reference) = edit(c_0603(false), Kicad::Keeps, json!({})).await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "unchanged");
    assert_eq!(body["reference"], reference);
    assert_eq!(body["dnp"], false);
    let sent = sent.lock().unwrap();
    assert_eq!(sent.begins, 0);
    let commands: Vec<_> = sent.named.iter().map(|(command, _)| *command).collect();
    assert_eq!(commands, ["GetItems"]);
}

#[tokio::test]
async fn a_flag_kicad_did_not_keep_is_an_uncertain_outcome() {
    let (result, sent, _) = edit(c_0603(false), Kicad::IgnoresFlags, json!({ "dnp": true })).await;
    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain")
    );
    assert!(
        text(&result).contains("dnp: expected true, observed false"),
        "{}",
        text(&result)
    );
    assert_eq!(sent.lock().unwrap().begins, 1);
}

/// The capture as KiCad reports it once locked.
fn locked_c_0603(linked: bool) -> kiapi::board::types::FootprintInstance {
    let mut footprint = c_0603(linked);
    footprint.locked = kiapi::common::types::LockedState::LsLocked as i32;
    footprint
}

#[tokio::test]
async fn the_lock_is_set_in_one_commit_and_read_back() {
    let before = c_0603(false);
    assert_eq!(
        before.locked,
        kiapi::common::types::LockedState::LsUnlocked as i32,
        "premise: KiCad reported the capture unlocked"
    );
    let (result, sent, _) = edit(before.clone(), Kicad::Keeps, json!({ "locked": true })).await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "applied");
    assert_eq!(body["locked"], true);
    assert_eq!(body["before"]["locked"], false);
    assert_eq!(body["changed"], json!(["locked"]));
    assert_eq!(body["undo"], "one KiCad undo step");

    let sent = sent.lock().unwrap();
    assert_eq!(sent.begins, 1, "one KiCad undo step");
    assert_eq!(sent.updates.len(), 1);
    assert_eq!(
        sent.updates[0].locked,
        kiapi::common::types::LockedState::LsLocked as i32
    );
    // Only the lock changed: the rest of KiCad's message went back as sent.
    let mut unchanged = sent.updates[0].clone();
    unchanged.locked = before.locked;
    assert_eq!(unchanged, before);
}

/// A footprint in a locked group stays locked in KiCad, so unlocking it is
/// refused before any commit; its other edits still work (#2182).
#[tokio::test]
async fn unlocking_a_footprint_in_a_locked_group_is_refused() {
    let footprint = locked_c_0603(true);
    let kiid = footprint.id.clone().unwrap().value;
    let unlock = json!({ "locked": false });
    let (result, sent, _) = edit(footprint.clone(), Kicad::LocksGroup, unlock).await;
    assert!(result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    let reason =
        format!("group 'CAPS' (g1) is locked and holds {kiid}; unlock the group in KiCad first");
    assert_eq!(body["error"], blocked(&reason), "{body}");
    assert_eq!(sent.lock().unwrap().begins, 0);

    let other = json!({ "dnp": true, "locked": true });
    let (result, _, _) = edit(footprint, Kicad::LocksGroup, other).await;
    assert!(!result.is_error, "{}", text(&result));
}

#[tokio::test]
async fn the_lock_is_cleared_without_a_warning_about_the_sync() {
    let (result, sent, _) = edit(
        locked_c_0603(true),
        Kicad::Keeps,
        json!({ "locked": false }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["locked"], false);
    assert_eq!(body["changed"], json!(["locked"]));
    assert_eq!(
        sent.lock().unwrap().updates[0].locked,
        kiapi::common::types::LockedState::LsUnlocked as i32
    );
    // update_pcb_from_schematic keeps the board's lock when it updates a
    // footprint (`update_footprint_item`), so a linked footprint's lock
    // needs no warning about the sync.
    let warning = body["warning"].as_str().unwrap();
    assert!(!warning.contains("update_pcb_from_schematic"), "{warning}");
}

#[tokio::test]
async fn a_lock_the_footprint_already_holds_sends_nothing() {
    let (result, sent, _) = edit(
        locked_c_0603(false),
        Kicad::Keeps,
        json!({ "locked": true }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "unchanged");
    assert_eq!(body["locked"], true);
    let sent = sent.lock().unwrap();
    assert_eq!((sent.begins, sent.updates.len()), (0, 0));
}

#[tokio::test]
async fn no_property_reports_the_lock_without_a_commit() {
    let (result, sent, _) = edit(locked_c_0603(false), Kicad::Keeps, json!({})).await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["locked"], true);
    assert_eq!(sent.lock().unwrap().begins, 0);
}

#[tokio::test]
async fn a_lock_kicad_did_not_keep_is_an_uncertain_outcome() {
    let (result, sent, _) =
        edit(c_0603(false), Kicad::IgnoresLock, json!({ "locked": true })).await;
    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain")
    );
    assert!(
        text(&result).contains("locked: expected true, observed false"),
        "{}",
        text(&result)
    );
    assert_eq!(sent.lock().unwrap().begins, 1);
}

/// The answer to a request KiCad refused with `status`: typed, with KiCad's
/// reason, and with nothing applied.
fn assert_kicad_refused(result: &CallToolResult, status: &str) {
    assert!(result.is_error);
    let body: serde_json::Value = serde_json::from_str(&text(result)).unwrap();
    let message = body["message"].as_str().unwrap();
    assert!(message.contains(status), "{body}");
    assert_eq!(body["error"], blocked(message), "{body}");
    assert_eq!(body["recovery"]["cause"], "kicad_api_rejection", "{body}");
    assert_eq!(body["recovery"]["evidence"]["status"], status, "{body}");
    assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
    assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
}

/// A fresh read proved the footprint unchanged. An answer that explains
/// nothing is still reported as unexpected (#2022).
#[tokio::test]
async fn an_update_kicad_refused_is_an_error_not_an_uncertain_outcome() {
    let (result, _, _) = edit(c_0603(false), Kicad::Refuses, json!({ "dnp": true })).await;
    assert_kicad_refused(&result, "AS_BAD_REQUEST");
    assert!(text(&result).contains("rejected"), "{}", text(&result));

    let (result, _, _) = edit(c_0603(false), Kicad::TimesOut, json!({ "dnp": true })).await;
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("handler_error"),
        "{}",
        text(&result)
    );
}

#[tokio::test]
async fn an_item_request_rejection_is_from_kicad_not_copperpour() {
    let (result, sent, _) = edit(
        c_0603(false),
        Kicad::RefusesItemsRequest,
        json!({ "dnp": true }),
    )
    .await;
    assert_kicad_refused(&result, "IRS_DOCUMENT_NOT_FOUND");
    assert_eq!(sent.lock().unwrap().commands, EDIT_READS);
}

#[tokio::test]
async fn a_per_item_update_rejection_is_from_kicad_not_copperpour() {
    let (result, sent, _) = edit(
        c_0603(false),
        Kicad::RefusesItemUpdate,
        json!({ "dnp": true }),
    )
    .await;
    assert_kicad_refused(&result, "ISC_INVALID_DATA");
    assert_eq!(sent.lock().unwrap().updates.len(), 1);
}

#[tokio::test]
async fn a_linked_footprint_warns_that_the_sync_sets_dnp_again() {
    let (result, _, _) = edit(
        c_0603(true),
        Kicad::Keeps,
        json!({ "dnp": true, "exclude_from_pos_files": true }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["linked_to_schematic"], true);
    let warning = body["warning"].as_str().unwrap();
    assert!(
        warning.contains(
            "update_pcb_from_schematic sets dnp and exclude_from_pos_files from the symbol"
        ),
        "{warning}"
    );
    assert!(warning.contains("in_pos_files)"), "{warning}");
}

#[tokio::test]
async fn a_missing_reference_is_refused_before_a_commit() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    let saved = b"(kicad_pcb (version 20240108))";
    std::fs::write(&board, saved).unwrap();
    let (server, sent) = spawn(&board, c_0603(false), Kicad::Keeps);
    let mut config = context(server.address().to_string()).config;
    config.eager_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "edit_component",
                "arguments": { "board": board, "reference": "R99", "dnp": true },
            }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(result["isError"], true);
    let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    let reason = "Footprint 'R99' not found";
    assert_preflight(&body, bad_reference, reason, &sent, &EDIT_READS);
    assert_eq!(std::fs::read(board).unwrap(), saved);
}

#[tokio::test]
async fn a_missing_reference_is_reported_when_no_edit_is_requested() {
    let (result, sent, _) = edit(c_0603(false), Kicad::Keeps, json!({ "reference": "R99" })).await;
    let reason = "Footprint 'R99' not found";
    assert_edit_preflight(&result, bad_reference, reason, &sent, &NO_EDIT_READS);
}

async fn assert_incomplete_footprint_inventory(kicad: Kicad) {
    let (result, sent, _) = edit(c_0603(false), kicad, json!({ "dnp": true })).await;
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    let reason = body["message"].as_str().unwrap();
    assert!(
        reason.starts_with("Cannot read footprint inventory:"),
        "{body}"
    );
    assert_edit_preflight(&result, blocked, reason, &sent, &EDIT_READS);
}

#[tokio::test]
async fn a_missing_inventory_payload_is_not_a_missing_reference() {
    assert_incomplete_footprint_inventory(Kicad::MissingItemsResponse).await;
}

#[tokio::test]
async fn an_unexpected_inventory_reply_type_is_not_a_missing_reference() {
    assert_incomplete_footprint_inventory(Kicad::WrongItemsResponse).await;
}

#[tokio::test]
async fn an_unreadable_footprint_is_not_a_missing_reference() {
    assert_incomplete_footprint_inventory(Kicad::UnreadableFootprint).await;
}

/// Current callers keep their answer: `reference`, `value` and
/// `footprint` at the top level, the library id written as
/// `list_footprints` writes it, whether a property was named or not, and
/// for a footprint whose library id is empty as well.
#[tokio::test]
async fn the_answer_keeps_the_keys_it_had() {
    let captured_value = c_0603(false)
        .value_field
        .and_then(|field| field.text)
        .and_then(|text| text.text)
        .map(|text| text.text)
        .unwrap();
    for (arguments, value) in [
        (json!({}), captured_value.as_str()),
        (json!({ "value": "1u" }), "1u"),
    ] {
        let (result, _, reference) = edit(c_0603(false), Kicad::Keeps, arguments.clone()).await;
        assert!(!result.is_error, "{}", text(&result));
        let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
        assert_eq!(body["reference"], reference, "{arguments}");
        assert_eq!(body["value"], value, "{arguments}");
        assert_eq!(
            body["footprint"], "Capacitor_SMD:C_0603_1608Metric",
            "{arguments}"
        );
    }

    let mut unnamed = c_0603(false);
    unnamed.definition.as_mut().unwrap().id = Some(Default::default());
    let (result, _, _) = edit(unnamed, Kicad::Keeps, json!({})).await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(
        body["footprint"], ":",
        "as list_footprints writes an empty id"
    );
}

/// A value edit of a footprint without a value field is refused with the
/// text it was refused with before, and nothing is sent.
#[tokio::test]
async fn a_footprint_without_a_value_field_refuses_a_value_edit() {
    let mut footprint = c_0603(false);
    footprint.value_field = None;
    let (result, sent, reference) = edit(footprint, Kicad::Keeps, json!({ "value": "1u" })).await;
    assert_edit_preflight(
        &result,
        blocked,
        &format!("Footprint '{reference}' has no editable value field"),
        &sent,
        &EDIT_READS,
    );
}

#[tokio::test]
async fn a_footprint_without_a_kiid_refuses_an_edit() {
    let mut footprint = c_0603(false);
    footprint.id = None;
    let (result, sent, reference) = edit(footprint, Kicad::Keeps, json!({ "dnp": true })).await;
    assert_edit_preflight(
        &result,
        blocked,
        &format!("footprint '{reference}' has no KIID"),
        &sent,
        &EDIT_READS,
    );
}

async fn assert_repeated_reference(arguments: serde_json::Value) {
    let commands: &[&str] = if arguments == json!({}) {
        &NO_EDIT_READS
    } else {
        &EDIT_READS
    };
    let (result, sent, reference) = edit(c_0603(false), Kicad::ListsTwice, arguments).await;
    assert_edit_preflight(
        &result,
        bad_reference,
        &format!("Footprint reference '{reference}' is ambiguous: KiCad returned 2 matches"),
        &sent,
        commands,
    );
}

#[tokio::test]
async fn a_repeated_reference_is_refused_before_a_commit() {
    assert_repeated_reference(json!({ "dnp": true })).await;
}

#[tokio::test]
async fn a_repeated_reference_is_refused_when_no_edit_is_requested() {
    assert_repeated_reference(json!({})).await;
}

fn c_0603_with(
    kiid: &str,
    reference: &str,
    linked: bool,
) -> kiapi::board::types::FootprintInstance {
    let mut footprint = c_0603(linked);
    footprint.id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    footprint
        .reference_field
        .as_mut()
        .unwrap()
        .text
        .as_mut()
        .unwrap()
        .text
        .as_mut()
        .unwrap()
        .text = reference.to_string();
    if let Some(text) = footprint
        .definition
        .as_mut()
        .and_then(|definition| definition.reference_field.as_mut())
        .and_then(|field| field.text.as_mut())
        .and_then(|board_text| board_text.text.as_mut())
    {
        text.text = reference.to_string();
    }
    footprint
}

#[tokio::test]
async fn a_board_owned_footprint_is_renamed_in_one_commit_and_read_back_by_kiid() {
    // Also covers KiCad's empty SheetPath (`[""]`) emitted for board-only
    // footprints placed directly on the board.
    let mut before = c_0603(false);
    before.symbol_path = Some(kiapi::common::types::SheetPath {
        path: vec![kiapi::common::types::Kiid {
            value: String::new(),
        }],
        path_human_readable: "/".to_string(),
    });
    let original_kiid = before.id.as_ref().unwrap().value.clone();
    let (result, sent, original_ref) = edit(
        before.clone(),
        Kicad::Keeps,
        json!({ "new_reference": "LOGO1" }),
    )
    .await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "applied");
    assert_eq!(body["kiid"], original_kiid);
    assert_eq!(body["reference"], "LOGO1");
    assert_eq!(body["before"]["reference"], original_ref);
    assert_eq!(body["changed"], json!(["reference"]));
    assert_eq!(body["linked_to_schematic"], false);
    assert_eq!(body["undo"], "one KiCad undo step");

    let sent = sent.lock().unwrap();
    assert_eq!(sent.begins, 1);
    let commands: Vec<_> = sent.named.iter().map(|(command, _)| *command).collect();
    assert_eq!(
        commands,
        [
            "GetItems",
            "BeginCommit",
            "UpdateItems",
            "EndCommit",
            "GetItems"
        ]
    );
    assert_eq!(sent.updates.len(), 1);
    assert_eq!(footprint_instance_reference(&sent.updates[0]), "LOGO1");
    // Only the reference field changed; the rest of KiCad's message went back verbatim.
    let mut unchanged = sent.updates[0].clone();
    unchanged.reference_field = before.reference_field.clone();
    if let (Some(def), Some(before_def)) =
        (unchanged.definition.as_mut(), before.definition.as_ref())
    {
        def.reference_field = before_def.reference_field.clone();
    }
    assert_eq!(unchanged, before);
}

#[tokio::test]
async fn a_schematic_linked_footprint_refuses_board_side_rename_before_commit() {
    let (result, sent, reference) = edit(
        c_0603(true),
        Kicad::Keeps,
        json!({ "new_reference": "C99" }),
    )
    .await;
    assert!(result.is_error, "{}", text(&result));
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked"),
        "{}",
        text(&result)
    );
    let msg = text(&result);
    assert!(msg.contains(&reference), "{msg}");
    assert!(msg.contains("edit_schematic_component"), "{msg}");
    assert!(msg.contains("update_pcb_from_schematic"), "{msg}");
    let sent = sent.lock().unwrap();
    assert_eq!((sent.begins, sent.updates.len()), (0, 0));
}

#[tokio::test]
async fn a_rename_to_an_existing_reference_is_refused_before_commit() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let fp1 = c_0603_with("fp-1", "LOGO1", false);
    let fp2 = c_0603_with("fp-2", "FID1", false);
    let (server, sent) = spawn_many(&board, vec![fp1, fp2], Kicad::Keeps);
    let result = handle_edit_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "LOGO1",
            "new_reference": "FID1",
        }),
        &context(server.address().to_string()),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{}", text(&result));
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked"),
        "{}",
        text(&result)
    );
    assert!(text(&result).contains("fp-2"), "{}", text(&result));
    assert!(text(&result).contains("FID1"), "{}", text(&result));
    let sent = sent.lock().unwrap();
    assert_eq!((sent.begins, sent.updates.len()), (0, 0));
}

#[tokio::test]
async fn a_shared_reference_without_kiid_is_ambiguous_and_names_each_kiid() {
    for arguments in [json!({}), json!({ "new_reference": "LOGO1" })] {
        let temp = tempfile::tempdir().unwrap();
        let board = temp.path().join("board.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
        let fp1 = c_0603_with("fp-logo", "REF**", false);
        let fp2 = c_0603_with("fp-fid", "REF**", false);
        let (server, sent) = spawn_many(&board, vec![fp1, fp2], Kicad::Keeps);
        let mut args = json!({ "board": board.to_string_lossy(), "reference": "REF**" });
        for (key, value) in arguments.as_object().unwrap() {
            args[key] = value.clone();
        }
        let result = handle_edit_component(&args, &context(server.address().to_string()))
            .await
            .unwrap();
        assert!(result.is_error, "{}", text(&result));
        let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(body["error"]["target"], "REF**", "{body}");
        assert_eq!(
            body["error"]["candidates"],
            json!(["fp-fid", "fp-logo"]),
            "{body}"
        );
        assert!(text(&result).contains("pass kiid"), "{}", text(&result));
        let sent = sent.lock().unwrap();
        assert_eq!((sent.begins, sent.updates.len()), (0, 0));
    }
}

#[tokio::test]
async fn kiid_disambiguates_duplicate_board_only_references_through_served_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let fp1 = c_0603_with("fp-logo", "REF**", false);
    let fp2 = c_0603_with("fp-fid", "REF**", false);
    let (server, sent) = spawn_many(&board, vec![fp1, fp2], Kicad::Keeps);
    let mut config = context(server.address().to_string()).config;
    config.eager_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();

    // Served dispatch: rename only `fp-logo` out of two `REF**` footprints.
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 40,
            "method": "tools/call",
            "params": {
                "name": "edit_component",
                "arguments": {
                    "board": board,
                    "reference": "REF**",
                    "kiid": "fp-logo",
                    "new_reference": "LOGO1",
                }
            }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_ne!(reply["isError"], true, "{reply}");
    let body: serde_json::Value =
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["status"], "applied");
    assert_eq!(body["kiid"], "fp-logo");
    assert_eq!(body["reference"], "LOGO1");
    assert_eq!(body["before"]["reference"], "REF**");
    assert_eq!(body["changed"], json!(["reference"]));
    assert_eq!(sent.lock().unwrap().begins, 1);

    // The second footprint is still `REF**` and can be inspected by `kiid`.
    let inspect = handle_edit_component(
        &json!({
            "board": board.to_string_lossy(),
            "reference": "REF**",
            "kiid": "fp-fid",
        }),
        &context(server.address().to_string()),
    )
    .await
    .unwrap();
    assert!(!inspect.is_error, "{}", text(&inspect));
    let inspect_body: serde_json::Value = serde_json::from_str(&text(&inspect)).unwrap();
    assert_eq!(inspect_body["status"], "unchanged");
    assert_eq!(inspect_body["kiid"], "fp-fid");
    assert_eq!(inspect_body["reference"], "REF**");
}

/// The report behind #1881: one footprint with an empty reference anywhere on
/// the board refused the edit of every other one. It no longer does. An empty
/// `reference` alone picks nothing and is the caller's mistake, not an issue
/// to report (#2022), and the footprint's KIID reaches it.
#[tokio::test]
async fn an_unreferenced_footprint_does_not_block_edits_and_needs_its_kiid() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let (server, sent) = spawn_many(
        &board,
        vec![
            c_0603_with("fp-logo", "", false),
            c_0603_with("fp-c1", "C1", false),
        ],
        Kicad::Keeps,
    );
    let mut config = context(server.address().to_string()).config;
    config.eager_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let call = async |mut arguments: serde_json::Value| {
        arguments["board"] = json!(board);
        let result = crate::test_support::served_call(&handler, "edit_component", arguments).await;
        (result.is_error, crate::test_support::result_json(&result))
    };

    let (is_error, body) = call(json!({ "reference": "C1" })).await;
    assert!(!is_error, "{body}");
    let (is_error, body) = call(json!({ "reference": "C1", "dnp": true })).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["kiid"], "fp-c1", "{body}");
    assert_eq!(body["changed"], json!(["dnp"]), "{body}");

    for arguments in [
        json!({ "reference": "" }),
        json!({ "reference": "", "dnp": true }),
    ] {
        let (is_error, body) = call(arguments).await;
        assert!(is_error, "{body}");
        let reason = body["message"].as_str().unwrap();
        assert!(reason.contains("pass kiid"), "{body}");
        assert_eq!(body["error"], bad_reference(reason), "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
    }
    assert!(reporter.captured().is_empty());
    assert_eq!(sent.lock().unwrap().updates.len(), 1);

    let (is_error, body) =
        call(json!({ "reference": "", "kiid": "fp-logo", "new_reference": "LOGO1" })).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["kiid"], "fp-logo", "{body}");
    assert_eq!(body["reference"], "LOGO1", "{body}");
}

#[tokio::test]
async fn a_stale_kiid_or_mismatched_reference_is_refused_as_stale_target() {
    let before = c_0603_with("fp-1", "LOGO1", false);
    let original_kiid = "fp-1";
    for (args, expected_snippet) in [
        (
            json!({ "kiid": "fp-missing", "new_reference": "LOGO2" }),
            "fp-missing",
        ),
        (
            json!({ "reference": "WRONG", "kiid": original_kiid, "new_reference": "LOGO2" }),
            "currently has reference 'LOGO1'",
        ),
        (
            json!({ "reference": "WRONG", "kiid": original_kiid }),
            "currently has reference 'LOGO1'",
        ),
    ] {
        let (result, sent, _) = edit(before.clone(), Kicad::Keeps, args.clone()).await;
        assert!(result.is_error, "{args}: {}", text(&result));
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("stale_target"),
            "{args}: {}",
            text(&result)
        );
        assert!(
            text(&result).contains(expected_snippet),
            "{args}: {}",
            text(&result)
        );
        let sent = sent.lock().unwrap();
        assert_eq!((sent.begins, sent.updates.len()), (0, 0));
    }
}

#[tokio::test]
async fn a_reference_kicad_did_not_keep_is_an_uncertain_outcome() {
    let (result, sent, original_ref) = edit(
        c_0603(false),
        Kicad::IgnoresReference,
        json!({ "new_reference": "LOGO1" }),
    )
    .await;
    assert!(result.is_error, "{}", text(&result));
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain"),
        "{}",
        text(&result)
    );
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains(&format!(
            "reference: expected \"LOGO1\", observed \"{original_ref}\""
        )),
        "{body}"
    );
    assert_eq!(sent.lock().unwrap().begins, 1);
}

#[tokio::test]
async fn a_rename_to_the_same_reference_is_a_noop_when_board_owned_and_blocked_when_linked() {
    let before = c_0603_with("fp-1", "LOGO1", false);
    let (result, sent, _) = edit(before, Kicad::Keeps, json!({ "new_reference": "LOGO1" })).await;
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["status"], "unchanged");
    assert_eq!(body["changed"], json!([]));
    assert_eq!(sent.lock().unwrap().begins, 0);

    let linked = c_0603_with("fp-1", "C1", true);
    let (result, sent, _) = edit(linked, Kicad::Keeps, json!({ "new_reference": "C1" })).await;
    assert!(result.is_error, "{}", text(&result));
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked"),
        "{}",
        text(&result)
    );
    assert_eq!(sent.lock().unwrap().begins, 0);
}

#[tokio::test]
async fn invalid_new_reference_and_kiid_arguments_are_refused_before_ipc() {
    let ctx = context("ipc:///nonexistent-copperpour-test-40.sock".to_string());
    for (args, field) in [
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "new_reference": "" }),
            "new_reference",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "new_reference": "   " }),
            "new_reference",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "new_reference": "R 1" }),
            "new_reference",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "new_reference": "R1\n" }),
            "new_reference",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "new_reference": 42 }),
            "new_reference",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "kiid": "" }),
            "kiid",
        ),
        (
            json!({ "board": "b.kicad_pcb", "reference": "R1", "kiid": 42 }),
            "kiid",
        ),
    ] {
        let result = handle_edit_component(&args, &ctx).await.unwrap();
        assert!(result.is_error, "{args}: {}", text(&result));
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{args}: {}",
            text(&result)
        );
        assert!(text(&result).contains(field), "{args}: {}", text(&result));
    }
}

use super::tests::{SHARED_FIRST_UUID, SHARED_SECOND_UUID};

/// One of `board_only_shared_reference.kicad_pcb`'s two `REF**` footprints, as KiCad's IPC API sent
/// it, with only its KIID varied (see the capture's README).
fn ref_star(kiid: &str) -> kiapi::board::types::FootprintInstance {
    let mut footprint = kiapi::board::types::FootprintInstance::decode(
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/board_only_shared_reference.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap();
    footprint.id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    footprint
}

async fn find(board: &Path, address: String, arguments: serde_json::Value) -> CallToolResult {
    let mut args = json!({ "board": board.to_string_lossy(), "reference": "REF**" });
    for (key, value) in arguments.as_object().unwrap() {
        args[key] = value.clone();
    }
    handle_find_component(&args, &context(address))
        .await
        .unwrap()
}

/// A reference two footprints share is refused as `ambiguous_target`
/// naming both KIIDs, sorted; `kiid` finds each, and a KIID no footprint
/// carries is `stale_target` (#880).
#[tokio::test]
async fn find_component_refuses_a_shared_reference_and_finds_each_by_kiid() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let footprints = vec![ref_star(SHARED_SECOND_UUID), ref_star(SHARED_FIRST_UUID)];
    let (server, _) = spawn_many(&board, footprints, Kicad::Keeps);
    let address = server.address().to_string();

    let ambiguous = find(&board, address.clone(), json!({})).await;
    assert!(ambiguous.is_error, "{}", text(&ambiguous));
    let body: serde_json::Value = serde_json::from_str(&text(&ambiguous)).unwrap();
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
    assert_eq!(body["error"]["target"], "REF**", "{body}");
    assert_eq!(
        body["error"]["candidates"],
        json!([SHARED_FIRST_UUID, SHARED_SECOND_UUID]),
        "{body}"
    );
    assert!(text(&ambiguous).contains("pass kiid"), "{body}");

    for kiid in [SHARED_FIRST_UUID, SHARED_SECOND_UUID] {
        let found = find(&board, address.clone(), json!({ "kiid": kiid })).await;
        assert!(!found.is_error, "{}", text(&found));
        let body: serde_json::Value = serde_json::from_str(&text(&found)).unwrap();
        assert_eq!(body["kiid"], kiid, "{body}");
        assert_eq!(body["reference"], "REF**", "{body}");
        assert_eq!(
            body["footprint"], "MountingHole:MountingHole_2.7mm_M2.5_DIN965",
            "{body}"
        );
    }

    let stale = find(&board, address, json!({ "kiid": "not-on-the-board" })).await;
    assert_eq!(
        crate::mcp::error::extract_error_kind(&stale).as_deref(),
        Some("stale_target"),
        "{}",
        text(&stale)
    );
}

/// A reference no footprint carries, empty or not, is the caller's mistake,
/// not an issue to report.
#[tokio::test]
async fn find_component_refuses_a_reference_no_footprint_carries() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let (server, sent) = spawn(&board, c_0603(false), Kicad::Keeps);
    let mut config = context(server.address().to_string()).config;
    config.eager_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    for (reference, reason) in [
        ("R99", "Footprint 'R99' not found"),
        ("", "Footprint '' not found"),
    ] {
        sent.lock().unwrap().commands.clear();
        let arguments = json!({ "board": board, "reference": reference });
        let result = crate::test_support::served_call(&handler, "find_component", arguments).await;
        assert_edit_preflight(&result, bad_reference, reason, &sent, &NO_EDIT_READS);
    }
    assert!(reporter.captured().is_empty());
}

/// The tools that edit a footprint's fields and pads type Copperpour's own
/// refusals, and none is an issue to report (#2125).
#[tokio::test]
async fn field_and_pad_net_edits_type_copperpours_own_refusals() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let footprints = vec![
        c_0603_with("fp-logo", "", false),
        c_0603_with("", "R5", false),
        ref_star("fp-1"),
        ref_star("fp-2"),
    ];
    let (server, sent) = spawn_many(&board, footprints, Kicad::Keeps);
    let mut config = context(server.address().to_string()).config;
    config.eager_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let ambiguous = "Footprint reference 'REF**' is ambiguous: KiCad returned 2 matches";
    for (tool, mut arguments) in [
        (
            "set_footprint_field",
            json!({ "name": "MPN", "value": "X" }),
        ),
        (
            "set_pad_net",
            json!({ "pad_number": "1", "net_name": "GND" }),
        ),
    ] {
        arguments["board"] = json!(board);
        for (reference, reason) in [
            ("R99", "Footprint 'R99' not found"),
            ("", "Footprint '' not found"),
            ("REF**", ambiguous),
        ] {
            sent.lock().unwrap().commands.clear();
            arguments["reference"] = json!(reference);
            let result = crate::test_support::served_call(&handler, tool, arguments.clone()).await;
            assert_edit_preflight(&result, bad_reference, reason, &sent, &EDIT_READS);
        }
        sent.lock().unwrap().commands.clear();
        arguments["reference"] = json!("R5");
        let result = crate::test_support::served_call(&handler, tool, arguments).await;
        let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
        let reason = "footprint 'R5' has no KIID";
        assert_eq!(
            body["error"],
            json!({ "kind": "plan_blocked", "operation": tool, "reasons": [reason] })
        );
        assert_eq!(sent.lock().unwrap().commands, EDIT_READS);
    }
    assert!(reporter.captured().is_empty());
}

/// A KIID KiCad lists on two footprints picks neither (#2086).
#[tokio::test]
async fn find_component_refuses_a_kiid_two_footprints_carry() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let footprints = vec![ref_star(SHARED_FIRST_UUID), ref_star(SHARED_FIRST_UUID)];
    let (server, _) = spawn_many(&board, footprints, Kicad::Keeps);
    let arguments = json!({ "kiid": SHARED_FIRST_UUID });
    let result = find(&board, server.address().to_string(), arguments).await;
    assert!(result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    let reason = format!("KiCad listed 2 footprints with KIID '{SHARED_FIRST_UUID}'");
    assert_eq!(
        body["error"],
        json!({ "kind": "plan_blocked", "operation": "find_component", "reasons": [reason] }),
        "{body}"
    );
}

/// A reference one footprint carries is found without `kiid`, and the
/// answer now carries its KIID.
#[tokio::test]
async fn find_component_reports_the_kiid_of_a_unique_reference() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();
    let (server, _) = spawn_many(
        &board,
        vec![
            c_0603_with("fp-1", "C1", false),
            ref_star(SHARED_FIRST_UUID),
        ],
        Kicad::Keeps,
    );
    let result = handle_find_component(
        &json!({ "board": board.to_string_lossy(), "reference": "C1" }),
        &context(server.address().to_string()),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{}", text(&result));
    let body: serde_json::Value = serde_json::from_str(&text(&result)).unwrap();
    assert_eq!(body["reference"], "C1", "{body}");
    assert_eq!(body["kiid"], "fp-1", "{body}");
    assert_eq!(body["sources"]["component"], "ipc", "{body}");
    assert_eq!(body["source_evidence"]["board_state"], "ipc", "{body}");
}
