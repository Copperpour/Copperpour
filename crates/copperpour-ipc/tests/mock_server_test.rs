//! IPC client tests against a mock KiCAD NNG server — no KiCAD required.
//!
//! A rep0 socket on inproc://<unique-name> plays KiCAD: it decodes the
//! ApiRequest envelope and returns canned ApiResponse messages. This lets CI
//! exercise the full encode → transport → decode → error-mapping path that
//! previously only ran against a live KiCAD session.

use copperpour_ipc::builders;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{
    IpcEditorDocument, IpcEditorKind, IpcProjectIdentity, IpcSelectionMutation,
    IpcSelectionMutationError, IpcSelectionMutationErrorKind, IpcSelectionObservationError,
    IpcSelectionObservationErrorKind, IpcSheetInstancePath, KiCadIpcClient, PingOutcome,
};
use prost::Message;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;

mod mock_kicad;
use mock_kicad::{MockKicad, doc_for, mock_project_dir, ok_response, reply_with, spawn_mock};

#[test]
fn get_nets_distinguishes_a_typed_empty_list_from_an_unrelated_empty_reply() {
    for kind in [
        "kiapi.board.commands.NetsResponse",
        "kiapi.common.commands.EndCommitResponse",
    ] {
        let mock = spawn_mock(move |request| {
            let command = request.message.unwrap();
            if command.type_url.ends_with("GetOpenDocuments") {
                return Some(open_board_response());
            }
            assert!(command.type_url.ends_with("GetNets"));
            Some(reply_with(builders::pack_any(
                &kiapi::board::commands::NetsResponse::default(),
                kind,
            )))
        });
        let result = KiCadIpcClient::new(&mock.url).get_nets();
        if kind.ends_with("NetsResponse") {
            assert!(result.unwrap().is_empty());
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("unexpected GetNets response type")
            );
        }
    }
}

fn open_board_response() -> kiapi::common::ApiResponse {
    let response = kiapi::common::commands::GetOpenDocumentsResponse {
        documents: vec![doc_for("test.kicad_pcb")],
    };
    reply_with(builders::pack_any(
        &response,
        "kiapi.common.commands.GetOpenDocumentsResponse",
    ))
}

fn version_response() -> kiapi::common::ApiResponse {
    let response = kiapi::common::commands::GetVersionResponse {
        version: Some(kiapi::common::types::KiCadVersion {
            major: 10,
            minor: 0,
            patch: 5,
            full_version: "10.0.5".to_string(),
        }),
    };
    reply_with(builders::pack_any(
        &response,
        "kiapi.common.commands.GetVersionResponse",
    ))
}

fn unsupported_response(code: kiapi::common::ApiStatusCode) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: code as i32,
            error_message: String::new(),
        }),
        header: None,
        message: None,
    }
}

#[test]
fn editor_state_observation_keeps_live_sheet_identity_and_unsupported_context_honest() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetVersion") {
            return Some(version_response());
        }
        if message.type_url.ends_with("GetOpenDocuments") {
            let command =
                kiapi::common::commands::GetOpenDocuments::decode(message.value.as_slice())
                    .expect("decode GetOpenDocuments");
            if command.r#type == kiapi::common::types::DocumentType::DoctypeSchematic as i32 {
                let response = kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypeSchematic as i32,
                        project: Some(kiapi::common::types::ProjectSpecifier {
                            name: "controller".to_string(),
                            path: "C:/design/controller".to_string(),
                        }),
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::SheetPath(
                                kiapi::common::types::SheetPath {
                                    path: vec![
                                        kiapi::common::types::Kiid {
                                            value: "root-kiid".to_string(),
                                        },
                                        kiapi::common::types::Kiid {
                                            value: "power-kiid".to_string(),
                                        },
                                    ],
                                    path_human_readable: "/power".to_string(),
                                },
                            ),
                        ),
                    }],
                };
                return Some(reply_with(builders::pack_any(
                    &response,
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )));
            }
            return Some(unsupported_response(
                kiapi::common::ApiStatusCode::AsUnhandled,
            ));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let state = KiCadIpcClient::new(&mock.url)
        .observe_editor_state()
        .expect("observe editor state");
    assert_eq!(state.kicad_version.full_version, "10.0.5");
    assert_eq!(state.evidence_source, "kicad_ipc");
    assert_eq!(state.active_editor, None);
    assert_eq!(state.active_document, None);
    assert_eq!(state.active_sheet_instance, None);

    let schematic = &state.editors[0];
    assert_eq!(schematic.editor, copperpour_ipc::IpcEditorKind::Schematic);
    assert!(schematic.addressable);
    assert_eq!(schematic.documents.len(), 1);
    assert_eq!(schematic.documents[0].document_path, None);
    assert_eq!(
        schematic.documents[0]
            .sheet_instance_path
            .as_ref()
            .expect("sheet path")
            .kiids,
        ["root-kiid", "power-kiid"]
    );
    assert_eq!(
        schematic.capabilities.read_selection.availability,
        copperpour_ipc::IpcCapabilityAvailability::Available
    );
    for capability in [
        &schematic.capabilities.observe_active_context,
        &schematic.capabilities.activate_document,
        &schematic.capabilities.activate_sheet,
        &schematic.capabilities.reveal_object,
        &schematic.capabilities.center_object,
        &schematic.capabilities.fit_view,
    ] {
        assert_eq!(
            capability.availability,
            copperpour_ipc::IpcCapabilityAvailability::Unsupported
        );
        assert_eq!(
            capability.evidence_source,
            "copperpour_bundled_kicad_protocol"
        );
        assert!(
            capability
                .reason
                .as_deref()
                .is_some_and(|reason| { reason.contains("no stable typed") })
        );
    }
    assert_eq!(
        schematic.capabilities.cross_probe.availability,
        copperpour_ipc::IpcCapabilityAvailability::Available
    );
    assert_eq!(
        schematic.capabilities.cross_probe.evidence_source,
        "copperpour_saved_structure_and_typed_live_context"
    );

    let pcb = &state.editors[1];
    assert_eq!(pcb.editor, copperpour_ipc::IpcEditorKind::Pcb);
    assert!(!pcb.addressable);
    assert!(pcb.documents.is_empty());
    assert_eq!(
        pcb.capabilities.cross_probe.availability,
        copperpour_ipc::IpcCapabilityAvailability::Unsupported
    );
    assert_eq!(
        pcb.capabilities.cross_probe.evidence_source,
        "copperpour_saved_structure_and_typed_live_context"
    );
    assert!(
        pcb.unavailable_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("AS_UNHANDLED"))
    );
}

#[test]
fn handled_empty_document_sets_are_not_inferred_as_closed_frames() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetVersion") {
            return Some(version_response());
        }
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse { documents: vec![] };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let state = KiCadIpcClient::new(&mock.url)
        .observe_editor_state()
        .expect("observe editor state");
    assert!(
        state
            .editors
            .iter()
            .all(|editor| editor.addressable && editor.documents.is_empty())
    );
}

#[test]
fn malformed_cross_type_document_identity_is_typed_and_never_retargeted() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetVersion") {
            return Some(version_response());
        }
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![kiapi::common::types::DocumentSpecifier {
                    r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                    project: None,
                    identifier: Some(
                        kiapi::common::types::document_specifier::Identifier::BoardFilename(
                            "wrong.kicad_pcb".to_string(),
                        ),
                    ),
                }],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let error = KiCadIpcClient::new(&mock.url)
        .observe_editor_state()
        .expect_err("cross-type document must refuse");
    assert!(
        error
            .chain()
            .any(|cause| cause.is::<copperpour_ipc::IpcDocumentObservationError>())
    );
}

#[test]
fn unsupported_status_is_typed_without_changing_existing_rejection_classification() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        assert!(message.type_url.ends_with("GetOpenDocuments"));
        Some(unsupported_response(
            kiapi::common::ApiStatusCode::AsUnimplemented,
        ))
    });
    let error = KiCadIpcClient::new(&mock.url)
        .get_open_documents_for(copperpour_ipc::IpcEditorKind::Pcb)
        .expect_err("unsupported command must fail");
    let status = copperpour_ipc::ApiStatusError::from_error(&error).expect("typed status");
    assert!(status.is_unsupported());
    assert_eq!(status.code_name, "AS_UNIMPLEMENTED");
    assert!(matches!(
        copperpour_ipc::IpcFailure::from_error(error),
        copperpour_ipc::IpcFailure::Rejected { .. }
    ));
}

#[test]
fn save_document_to_string_targets_the_named_open_board() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("SaveDocumentToString") {
            let command =
                kiapi::common::commands::SaveDocumentToString::decode(message.value.as_slice())
                    .expect("decode SaveDocumentToString");
            let document = command.document.expect("target document");
            assert_eq!(
                document.identifier,
                Some(
                    kiapi::common::types::document_specifier::Identifier::BoardFilename(
                        "test.kicad_pcb".to_string()
                    )
                )
            );
            let response = kiapi::common::commands::SavedDocumentResponse {
                document: Some(document),
                contents: "(kicad_pcb (version 20260206))".to_string(),
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.SavedDocumentResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");
    let snapshot = client
        .save_document_to_string_in(document)
        .expect("live board snapshot");
    assert_eq!(snapshot, "(kicad_pcb (version 20260206))");
}

#[test]
fn effective_routing_rules_preserve_complete_kicad_values() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("GetNets") {
            let response = kiapi::board::commands::NetsResponse {
                nets: vec![kiapi::board::types::Net {
                    code: Some(kiapi::board::types::NetCode { value: 7 }),
                    name: "GND".to_string(),
                }],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.board.commands.NetsResponse",
            )));
        }
        if message.type_url.ends_with("GetNetClassForNets") {
            let command =
                kiapi::board::commands::GetNetClassForNets::decode(message.value.as_slice())
                    .expect("decode GetNetClassForNets");
            assert_eq!(command.net.len(), 1);
            assert_eq!(command.net[0].name, "GND");
            assert_eq!(command.net[0].code.as_ref().map(|code| code.value), Some(7));

            let via_stack = kiapi::board::types::PadStack {
                drill: Some(kiapi::board::types::DrillProperties {
                    diameter: Some(kiapi::common::types::Vector2 {
                        x_nm: 600_000,
                        y_nm: 600_000,
                    }),
                    ..Default::default()
                }),
                copper_layers: vec![kiapi::board::types::PadStackLayer {
                    size: Some(kiapi::common::types::Vector2 {
                        x_nm: 1_200_000,
                        y_nm: 1_200_000,
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let class = kiapi::common::project::NetClass {
                name: "Default".to_string(),
                board: Some(kiapi::common::project::NetClassBoardSettings {
                    clearance: Some(kiapi::common::types::Distance { value_nm: 200_000 }),
                    track_width: Some(kiapi::common::types::Distance { value_nm: 250_000 }),
                    via_stack: Some(via_stack),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let response = kiapi::board::commands::NetClassForNetsResponse {
                classes: [("GND".to_string(), class)].into_iter().collect(),
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.board.commands.NetClassForNetsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");
    let rules = client
        .get_effective_routing_rules_in(document)
        .expect("effective rules");
    let gnd = rules.get("GND").expect("GND rules");
    assert_eq!(gnd.class_name, "Default");
    assert_eq!(gnd.track_width_mm, Some(0.25));
    assert_eq!(gnd.clearance_mm, Some(0.2));
    assert_eq!(gnd.via_diameter_mm, Some(1.2));
    assert_eq!(gnd.via_drill_mm, Some(0.6));
}

#[test]
fn ping_roundtrips_through_mock() {
    let mock = spawn_mock(|req| {
        // The envelope must carry a client name and a packed command.
        assert!(req.header.is_some());
        let header = req.header.unwrap();
        assert!(header.client_name.starts_with("copperpour-"));
        let msg = req.message.expect("request must pack a command");
        assert!(
            msg.type_url.ends_with("kiapi.common.commands.Ping"),
            "unexpected type_url: {}",
            msg.type_url
        );
        Some(ok_response())
    });

    let client = KiCadIpcClient::new(&mock.url);
    assert!(client.ping().unwrap());
    assert_eq!(client.ping_outcome(), PingOutcome::Responsive);
}

#[test]
fn explicit_kicad_token_is_sent_in_request_header() {
    let mock = spawn_mock(|req| {
        let header = req.header.expect("request header");
        assert_eq!(header.kicad_token, "linux-instance-token");
        Some(ok_response())
    });

    let client = KiCadIpcClient::new_with_token(&mock.url, "linux-instance-token");
    assert!(client.ping().unwrap());
}

#[test]
fn kicad_error_status_maps_to_err() {
    let mock = spawn_mock(|_req| {
        Some(kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
                error_message: "no board open".to_string(),
            }),
            header: None,
            message: None,
        })
    });

    let client = KiCadIpcClient::new(&mock.url);
    // ping() swallows errors into Ok(false) by design — that's the
    // "KiCAD unreachable" UX. It must not be Ok(true) and must not hang.
    assert!(!client.ping().unwrap());

    // KiCad received this request and refused it, so it is not "unreachable":
    // ping_outcome must not name a transport reason for it (#532).
    match client.ping_outcome() {
        PingOutcome::RequestFailed { message, status } => {
            assert!(message.contains("no board open"), "{message}");
            assert_eq!(status, Some(kiapi::common::ApiStatusCode::AsBadRequest));
        }
        other => panic!("a KiCad error status is not a transport failure: {other:?}"),
    }

    // A typed call surfaces the error text.
    let err = client.get_open_documents().unwrap_err().to_string();
    assert!(err.contains("no board open"), "unexpected error: {err}");
}

/// A reply with no status or an unknown status code is malformed, and still
/// an unknown outcome; a status KiCad defines is neither.
#[test]
fn malformed_envelopes_are_typed_under_an_unknown_outcome() {
    use copperpour_ipc::MalformedReply;
    use copperpour_ipc::client::IpcOutcomeUnknown;
    for (status, malformed) in [
        (None, true),
        (Some(999), true),
        (
            Some(kiapi::common::ApiStatusCode::AsBadRequest as i32),
            false,
        ),
    ] {
        let mock = spawn_mock(move |_req| {
            Some(kiapi::common::ApiResponse {
                status: status.map(|status| kiapi::common::ApiResponseStatus {
                    status,
                    error_message: String::new(),
                }),
                header: None,
                message: None,
            })
        });
        let error = KiCadIpcClient::new(&mock.url)
            .get_open_documents()
            .unwrap_err();
        assert_eq!(error.is::<MalformedReply>(), malformed, "{error:#}");
        assert_eq!(error.is::<IpcOutcomeUnknown>(), malformed, "{error:#}");
    }
}

#[test]
fn unreachable_endpoint_errors_fast() {
    // Nothing listens here; dial must fail with an error, not hang.
    let client = KiCadIpcClient::new("tcp://127.0.0.1:1");
    let start = std::time::Instant::now();
    let result = client.get_open_documents();
    assert!(result.is_err());
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "dial to dead endpoint took {:?}",
        start.elapsed()
    );
}

#[test]
fn empty_socket_path_is_configuration_error() {
    // Clear KICAD_API_SOCKET influence by passing explicit empty and hoping
    // the env var isn't set in CI; if it is, skip.
    if std::env::var("KICAD_API_SOCKET").is_ok() {
        eprintln!("SKIP: KICAD_API_SOCKET set in environment");
        return;
    }
    let client = KiCadIpcClient::new("");
    let err = client.get_open_documents().unwrap_err().to_string();
    assert!(
        err.contains("socket path not configured"),
        "unexpected error: {err}"
    );
    assert!(
        err.contains("TROUBLESHOOTING"),
        "error should link the troubleshooting guide: {err}"
    );
}

// ─── CreateItems outcome handling ─────────────────────────────────────────────
//
// Ported from emolitor's PR #66 (which exercised these against the
// ParseAndCreateItemsFromString path) and adapted to the typed create_items
// API: the per-item accounting bugs they guard are identical.

/// A mock KiCAD with one board open that answers every CreateItems with
/// `results`.
fn spawn_mock_creating(results: Vec<kiapi::common::commands::ItemCreationResult>) -> MockKicad {
    spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else {
            assert!(message.type_url.ends_with("CreateItems"));
            let response = kiapi::common::commands::CreateItemsResponse {
                header: None,
                // IRS_OK even though nothing may have been created — the
                // response shape the proto explicitly warns about.
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                created_items: results.clone(),
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.CreateItemsResponse",
            )))
        }
    })
}

fn creation_result(
    code: kiapi::common::commands::ItemStatusCode,
    message: &str,
) -> kiapi::common::commands::ItemCreationResult {
    kiapi::common::commands::ItemCreationResult {
        status: Some(kiapi::common::commands::ItemStatus {
            code: code as i32,
            error_message: message.to_string(),
        }),
        item: None,
    }
}

fn any_item() -> prost_types::Any {
    builders::pack_any(&kiapi::common::commands::Ping {}, "test.Item")
}

#[test]
fn a_rejected_item_is_not_counted_as_created() {
    // The regression this guards: created_items is documented as "status of
    // each item TO BE created", so a rejection still occupies a slot. Counting
    // the vector's length would call this a success and put the phantom back.
    let mock = spawn_mock_creating(vec![creation_result(
        kiapi::common::commands::ItemStatusCode::IscInvalidData,
        "footprint has no pads",
    )]);

    let client = KiCadIpcClient::new(&mock.url);
    let err = client
        .create_items(vec![any_item()])
        .unwrap_err()
        .to_string();

    assert!(err.contains("created 0 of 1"), "must report failure: {err}");
    // The per-item reason is what makes this diagnosable.
    assert!(
        err.contains("ISC_INVALID_DATA") && err.contains("footprint has no pads"),
        "must surface KiCAD's own reason: {err}"
    );
}

#[test]
fn an_empty_result_list_still_reports_failure() {
    // KiCAD 10.0's actual behaviour: an empty CreateItemsResponse with IRS_OK.
    let mock = spawn_mock_creating(vec![]);
    let client = KiCadIpcClient::new(&mock.url);
    let err = client
        .create_items(vec![any_item()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("created no items"), "unexpected: {err}");
    assert!(err.contains("no items at all"), "unexpected: {err}");
}

#[test]
fn a_created_item_counts() {
    let mock = spawn_mock_creating(vec![creation_result(
        kiapi::common::commands::ItemStatusCode::IscOk,
        "",
    )]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .create_items(vec![any_item()])
        .expect("an ISC_OK result is a created item");
}

#[test]
fn a_defaulted_status_counts_only_when_an_item_came_back() {
    // Protobuf cannot distinguish "unset" from "explicitly zero", so an
    // ISC_UNKNOWN status is only evidence of success if an item is attached.
    let with_item = kiapi::common::commands::ItemCreationResult {
        status: None,
        item: Some(prost_types::Any::default()),
    };
    let mock = spawn_mock_creating(vec![with_item]);
    let client = KiCadIpcClient::new(&mock.url);
    client
        .create_items(vec![any_item()])
        .expect("an item with a defaulted status was still created");

    // The same defaulted status with nothing attached created nothing.
    let without_item = kiapi::common::commands::ItemCreationResult {
        status: Some(kiapi::common::commands::ItemStatus {
            code: kiapi::common::commands::ItemStatusCode::IscUnknown as i32,
            error_message: String::new(),
        }),
        item: None,
    };
    let mock = spawn_mock_creating(vec![without_item]);
    let client = KiCadIpcClient::new(&mock.url);
    assert!(
        client.create_items(vec![any_item()]).is_err(),
        "a bare ISC_UNKNOWN with no item must not count as created"
    );
}

#[test]
fn a_mixed_response_counts_only_the_successes() {
    let mock = spawn_mock_creating(vec![
        creation_result(kiapi::common::commands::ItemStatusCode::IscOk, ""),
        creation_result(
            kiapi::common::commands::ItemStatusCode::IscInvalidData,
            "bad",
        ),
    ]);
    let client = KiCadIpcClient::new(&mock.url);
    let err = client
        .create_items(vec![any_item(), any_item()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("created 1 of 2"), "unexpected: {err}");
    assert!(
        err.contains("item 1") && err.contains("ISC_INVALID_DATA") && err.contains("bad"),
        "the rejected slot must be identified: {err}"
    );
}

/// End-to-end placement through the mock: the FootprintInstance sent over the
/// wire must carry the footprint's graphics (courtyard/silk/fab) as children
/// alongside its pads — a pads-only instance trips lib_footprint_mismatch and
/// makes courtyard DRC meaningless.
#[test]
fn place_footprint_sends_graphics_children() {
    use copperpour_ipc::{IpcGraphicDefinition, IpcPadDefinition};

    let captured: Arc<Mutex<Option<kiapi::common::commands::CreateItems>>> =
        Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else if message.type_url.ends_with("GetItems") {
            // Before creation the board is empty; afterwards it holds exactly
            // what CreateItems carried, so the client's verification pass sees
            // its own footprint.
            let items = captured_in_mock
                .lock()
                .unwrap()
                .as_ref()
                .map(|create| create.items.clone())
                .unwrap_or_default();
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            )))
        } else {
            assert!(message.type_url.ends_with("CreateItems"));
            let mut create =
                kiapi::common::commands::CreateItems::decode(message.value.as_slice()).unwrap();
            let item = &mut create.items[0];
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
            footprint.id = Some(kiapi::common::types::Kiid {
                value: "placed-footprint".into(),
            });
            *item = builders::pack_any(&footprint, "kiapi.board.types.FootprintInstance");
            let created_items = create
                .items
                .iter()
                .cloned()
                .map(|item| kiapi::common::commands::ItemCreationResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                        error_message: String::new(),
                    }),
                    item: Some(item),
                })
                .collect();
            *captured_in_mock.lock().unwrap() = Some(create);
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::CreateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items,
                },
                "kiapi.common.commands.CreateItemsResponse",
            )))
        }
    });

    let pads = vec![IpcPadDefinition {
        number: "1".to_string(),
        pad_type: "smd".to_string(),
        shape: "roundrect".to_string(),
        x: -0.5,
        y: 0.0,
        rotation: 0.0,
        size_x: 0.5,
        size_y: 0.5,
        drill_x: None,
        drill_y: None,
        drill_oval: false,
        layers: vec!["F.Cu".to_string()],
        roundrect_ratio: 0.25,
        metadata: Default::default(),
        custom: None,
    }];
    let graphics = vec![
        IpcGraphicDefinition::Rect {
            start: (-0.8, -0.7),
            end: (0.8, 0.7),
            layer: "F.CrtYd".to_string(),
            width: 0.05,
            line_style: copperpour_ipc::IpcLineStyle::Solid,
            filled: false,
            solder_mask: None,
        },
        IpcGraphicDefinition::Line {
            start: (-0.6, -0.5),
            end: (0.6, -0.5),
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style: copperpour_ipc::IpcLineStyle::Solid,
            solder_mask: None,
        },
        IpcGraphicDefinition::Text {
            text: "R_0402".to_string(),
            position: (0.0, 1.17),
            rotation: 0.0,
            layer: "F.Fab".to_string(),
            size: 0.26,
            stroke_width_mm: 0.04,
            keep_upright: true,
            style: Default::default(),
        },
    ];

    let client = KiCadIpcClient::new(&mock.url);
    let placed = client
        .place_footprint(
            &mock_board("test.kicad_pcb"),
            "Resistor_SMD:R_0402",
            "R1",
            "R_0402",
            &pads,
            &graphics,
            &copperpour_ipc::IpcFieldPlacement::default(),
            10.0,
            20.0,
            0.0,
            "F.Cu",
        )
        .expect("placement through the mock should succeed");
    assert_eq!(placed.reference, "R1");

    let create = captured.lock().unwrap().take().expect("CreateItems sent");
    assert_eq!(create.items.len(), 1);
    let footprint =
        kiapi::board::types::FootprintInstance::decode(create.items[0].value.as_slice())
            .expect("sent item must be a FootprintInstance");
    let children = footprint.definition.expect("definition").items;
    let pads_sent = children
        .iter()
        .filter(|any| any.type_url.ends_with("kiapi.board.types.Pad"))
        .count();
    let shapes_sent = children
        .iter()
        .filter(|any| any.type_url.ends_with("BoardGraphicShape"))
        .count();
    let texts_sent = children
        .iter()
        .filter(|any| any.type_url.ends_with("BoardText"))
        .count();
    assert_eq!(pads_sent, 1, "pad child missing");
    assert_eq!(shapes_sent, 2, "courtyard rect + silk line must be sent");
    assert_eq!(texts_sent, 1, "fab text must be sent");
}

#[test]
fn footprint_placement_does_not_accept_a_matching_pose_under_another_kiid() {
    assert_unverified_footprint_creation(
        |footprint| footprint.id.as_mut().unwrap().value = "replacement".into(),
        "readback does not list the created footprint KIID",
    );
}

#[test]
fn footprint_placement_does_not_accept_an_omitted_zero_angle() {
    assert_unverified_footprint_creation(
        |footprint| footprint.orientation = None,
        "footprint has no readable orientation",
    );
}

#[test]
fn footprint_placement_does_not_accept_a_changed_reference_or_pose() {
    assert_unverified_footprint_creation(
        |footprint| footprint.reference_field = None,
        "readback has an unexpected footprint reference",
    );
    assert_unverified_footprint_creation(
        |footprint| footprint.position = Some(builders::vec2(55.0, 65.0)),
        "readback has an unexpected footprint pose",
    );
}

fn assert_unverified_footprint_creation(
    alter_readback: impl Fn(&mut kiapi::board::types::FootprintInstance) + Send + 'static,
    expected_reason: &str,
) {
    use kiapi::common::{commands, types::ItemRequestStatus};
    let placed = Mutex::new(None::<prost_types::Any>);
    let mock = spawn_mock(move |request| {
        let command = request.message.unwrap();
        match builders::any_type_name(&command) {
            "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
            "kiapi.common.commands.GetItems" => Some(reply_with(builders::pack_any(
                &commands::GetItemsResponse {
                    header: None,
                    status: ItemRequestStatus::IrsOk as i32,
                    items: placed.lock().unwrap().iter().cloned().collect(),
                },
                "kiapi.common.commands.GetItemsResponse",
            ))),
            "kiapi.common.commands.CreateItems" => {
                let request = commands::CreateItems::decode(command.value.as_slice()).unwrap();
                let mut footprint = kiapi::board::types::FootprintInstance::decode(
                    request.items[0].value.as_slice(),
                )
                .unwrap();
                let item = |footprint: &kiapi::board::types::FootprintInstance| {
                    builders::pack_any(footprint, "kiapi.board.types.FootprintInstance")
                };
                footprint.id = Some(kiapi::common::types::Kiid {
                    value: "created-kiid".into(),
                });
                let mut result = creation_result(commands::ItemStatusCode::IscOk, "");
                result.item = Some(item(&footprint));
                alter_readback(&mut footprint);
                *placed.lock().unwrap() = Some(item(&footprint));
                Some(reply_with(builders::pack_any(
                    &commands::CreateItemsResponse {
                        header: None,
                        status: ItemRequestStatus::IrsOk as i32,
                        created_items: vec![result],
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                )))
            }
            other => panic!("unexpected {other}"),
        }
    });
    let mut sent = kicad_footprint("sent", "R1");
    sent.orientation = Some(Default::default());
    let item = builders::pack_any(&sent, "kiapi.board.types.FootprintInstance");
    let error = KiCadIpcClient::new(&mock.url)
        .place_footprint_item(&mock_board("test.kicad_pcb"), "R1", item)
        .unwrap_err();
    let unknown = error
        .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
        .unwrap();
    assert!(
        unknown.reason.contains("created-kiid")
            && unknown.reason.contains("test.kicad_pcb")
            && unknown.reason.contains(expected_reason),
        "{unknown}"
    );
}

#[test]
fn create_items_requires_a_typed_response_payload() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request message");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else {
            assert!(message.type_url.ends_with("CreateItems"));
            Some(ok_response())
        }
    });
    let client = KiCadIpcClient::new(&mock.url);
    let item = builders::pack_any(&kiapi::common::commands::Ping {}, "test.Item");

    let error = client.create_items(vec![item]).unwrap_err().to_string();

    assert!(error.contains("no CreateItems response payload"), "{error}");
}

#[test]
fn update_items_rejects_missing_per_item_results() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request message");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else {
            assert!(message.type_url.ends_with("UpdateItems"));
            let response = kiapi::common::commands::UpdateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                updated_items: vec![],
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.UpdateItemsResponse",
            )))
        }
    });
    let client = KiCadIpcClient::new(&mock.url);
    let item = builders::pack_any(&kiapi::common::commands::Ping {}, "test.Item");

    let error = client.update_items(vec![item]).unwrap_err().to_string();

    assert!(
        error.contains("0 update results for 1 requested"),
        "{error}"
    );
}

#[test]
fn create_item_rejection_is_distinct_from_request_and_unknown_statuses() {
    use copperpour_ipc::IpcFailure;
    use copperpour_ipc::client::{ItemRejection, ItemRejectionRollback};
    use kiapi::common::{commands::*, types::ItemRequestStatus};

    for (request_status, row_code, exact_type, expected) in [
        (
            ItemRequestStatus::IrsOk,
            Some(ItemStatusCode::IscExisting as i32),
            true,
            Some(ItemStatusCode::IscExisting),
        ),
        (
            ItemRequestStatus::IrsOk,
            Some(ItemStatusCode::IscInvalidType as i32),
            true,
            Some(ItemStatusCode::IscInvalidType),
        ),
        (
            ItemRequestStatus::IrsOk,
            Some(ItemStatusCode::IscUnknown as i32),
            true,
            None,
        ),
        (ItemRequestStatus::IrsOk, Some(12345), true, None),
        (ItemRequestStatus::IrsOk, None, true, None),
        (
            ItemRequestStatus::IrsOk,
            Some(ItemStatusCode::IscExisting as i32),
            false,
            None,
        ),
        (
            ItemRequestStatus::IrsDocumentNotFound,
            Some(ItemStatusCode::IscExisting as i32),
            true,
            None,
        ),
    ] {
        let mock = spawn_mock(move |request| {
            assert!(request.message.unwrap().type_url.ends_with("CreateItems"));
            Some(reply_with(builders::pack_any(
                &CreateItemsResponse {
                    status: request_status as i32,
                    created_items: vec![ItemCreationResult {
                        status: row_code.map(|code| ItemStatus {
                            code,
                            error_message: "create detail".into(),
                        }),
                        item: None,
                    }],
                    ..Default::default()
                },
                if exact_type {
                    "kiapi.common.commands.CreateItemsResponse"
                } else {
                    "kiapi.common.commands.UpdateItemsResponse"
                },
            )))
        });
        let error = KiCadIpcClient::new(mock.url.clone())
            .create_items_in(doc_for("test.kicad_pcb"), vec![prost_types::Any::default()])
            .unwrap_err();
        let failure = IpcFailure::from_error(error);
        if let Some(expected) = expected {
            let IpcFailure::ItemRejected {
                rejection,
                rollback: ItemRejectionRollback::NotEstablished,
                ..
            } = failure
            else {
                panic!("expected item rejection without rollback evidence: {failure:?}");
            };
            let ItemRejection::Create {
                requested_count: 1,
                reported_created_count: 0,
                rejected_items,
                ..
            } = *rejection
            else {
                panic!("expected create rejection");
            };
            assert_eq!(rejected_items.len(), 1);
            assert_eq!(rejected_items[0].reply_index, 0);
            assert_eq!(rejected_items[0].status, expected);
            assert_eq!(rejected_items[0].error_message, "create detail");
        } else {
            let IpcFailure::Rejected { status, .. } = failure else {
                panic!("unexpected item classification: {failure:?}");
            };
            assert_eq!(
                status.as_deref(),
                (request_status != ItemRequestStatus::IrsOk)
                    .then_some(request_status.as_str_name())
            );
        }
    }
}

#[test]
fn delete_item_rejection_preserves_the_failed_kiid_after_an_accepted_row() {
    use copperpour_ipc::IpcFailure;
    use copperpour_ipc::client::{ItemRejection, ItemRejectionRollback};
    use kiapi::common::{
        commands::*,
        types::{ItemRequestStatus, Kiid},
    };

    for (code, expected, short_reply, exact_type) in [
        (
            ItemDeletionStatus::IdsImmutable as i32,
            Some(ItemDeletionStatus::IdsImmutable),
            false,
            true,
        ),
        (
            ItemDeletionStatus::IdsImmutable as i32,
            Some(ItemDeletionStatus::IdsImmutable),
            true,
            true,
        ),
        (
            ItemDeletionStatus::IdsNonexistent as i32,
            Some(ItemDeletionStatus::IdsNonexistent),
            false,
            true,
        ),
        (ItemDeletionStatus::IdsUnknown as i32, None, false, true),
        (12345, None, false, true),
        (ItemDeletionStatus::IdsImmutable as i32, None, false, false),
    ] {
        let mock = spawn_mock(move |request| {
            assert!(request.message.unwrap().type_url.ends_with("DeleteItems"));
            Some(reply_with(builders::pack_any(
                &DeleteItemsResponse {
                    status: ItemRequestStatus::IrsOk as i32,
                    deleted_items: vec![
                        ItemDeletionResult {
                            id: Some(Kiid {
                                value: "indeterminate".into(),
                            }),
                            status: ItemDeletionStatus::IdsUnknown as i32,
                        },
                        ItemDeletionResult {
                            id: Some(Kiid {
                                value: "accepted".into(),
                            }),
                            status: ItemDeletionStatus::IdsOk as i32,
                        },
                        ItemDeletionResult {
                            id: Some(Kiid {
                                value: "refused".into(),
                            }),
                            status: code,
                        },
                    ],
                    ..Default::default()
                },
                if exact_type {
                    "kiapi.common.commands.DeleteItemsResponse"
                } else {
                    "kiapi.common.commands.UpdateItemsResponse"
                },
            )))
        });
        let mut requested = vec!["refused".into(), "accepted".into(), "indeterminate".into()];
        if short_reply {
            // Six omitted IDs (#673): an unsorted `HashSet` iteration would
            // land in sorted order only 1 time in 720, and the deterministic
            // every-run guard is the `sorted_unreported_kiids` unit test.
            requested.extend(
                [
                    "omitted-f",
                    "omitted-c",
                    "omitted-z",
                    "omitted-a",
                    "omitted-e",
                    "omitted-b",
                ]
                .map(String::from),
            );
        }
        let error = KiCadIpcClient::new(mock.url.clone())
            .delete_items_in(doc_for("test.kicad_pcb"), requested)
            .unwrap_err();
        if short_reply {
            assert!(
                error
                    .to_string()
                    .contains("3 deletion results for 9 requested")
            );
        }
        let failure = IpcFailure::from_error(error);
        if let Some(expected) = expected {
            let IpcFailure::ItemRejected {
                rejection,
                rollback: ItemRejectionRollback::NotEstablished,
                ..
            } = failure
            else {
                panic!("expected item rejection without rollback evidence: {failure:?}");
            };
            let ItemRejection::Delete {
                reported_deleted_kiids,
                rejected_items,
                unclassified_kiids,
                unreported_kiids,
                ..
            } = *rejection
            else {
                panic!("expected delete rejection");
            };
            assert_eq!(reported_deleted_kiids, ["accepted"]);
            assert_eq!(unclassified_kiids, ["indeterminate"]);
            assert_eq!(
                unreported_kiids,
                if short_reply {
                    &[
                        "omitted-a",
                        "omitted-b",
                        "omitted-c",
                        "omitted-e",
                        "omitted-f",
                        "omitted-z",
                    ][..]
                } else {
                    &[]
                }
            );
            assert_eq!(rejected_items.len(), 1);
            assert_eq!(rejected_items[0].kiid, "refused");
            assert_eq!(rejected_items[0].status, expected);
        } else {
            assert!(
                matches!(failure, IpcFailure::Rejected { status: None, .. }),
                "{failure:?}"
            );
        }
    }
}

#[test]
fn delete_items_surfaces_per_item_failure() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request message");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else {
            assert!(message.type_url.ends_with("DeleteItems"));
            let response = kiapi::common::commands::DeleteItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                deleted_items: vec![kiapi::common::commands::ItemDeletionResult {
                    id: Some(kiapi::common::types::Kiid {
                        value: "missing-id".to_string(),
                    }),
                    status: kiapi::common::commands::ItemDeletionStatus::IdsNonexistent as i32,
                }],
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.DeleteItemsResponse",
            )))
        }
    });
    let client = KiCadIpcClient::new(&mock.url);

    let error = client
        .delete_items(vec!["missing-id".to_string()])
        .unwrap_err()
        .to_string();

    assert!(error.contains("IDS_NONEXISTENT"), "{error}");
    assert!(error.contains("missing-id"), "{error}");
}

/// KiCad before 10.0.7 builds per-item deletion results and never attaches
/// them, so a successful delete comes back with an empty `deleted_items`.
/// Treating that as failure is what made delete_component report "0 deletion
/// results" for deletions that had actually happened (#116). KiCad 10.0.7 and
/// later return one result per item (KiCad 77e2d53da2), which the strict
/// branch checks; the empty list stays accepted for the older releases.
#[test]
fn an_empty_deletion_result_list_is_not_a_failure() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request message");
        if message.type_url.ends_with("GetOpenDocuments") {
            Some(open_board_response())
        } else {
            assert!(message.type_url.ends_with("DeleteItems"));
            let response = kiapi::common::commands::DeleteItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                deleted_items: vec![],
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.DeleteItemsResponse",
            )))
        }
    });
    let client = KiCadIpcClient::new(&mock.url);

    client
        .delete_items(vec!["some-id".to_string()])
        .expect("an empty result list means KiCad said nothing, not that it failed");
}

#[test]
fn failed_multi_step_commit_is_dropped() {
    let actions = Arc::new(Mutex::new(Vec::new()));
    let captured_actions = actions.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request message");
        if message.type_url.ends_with("BeginCommit") {
            let response = kiapi::common::commands::BeginCommitResponse {
                id: Some(kiapi::common::types::Kiid {
                    value: "commit-1".to_string(),
                }),
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.BeginCommitResponse",
            )))
        } else {
            assert!(message.type_url.ends_with("EndCommit"));
            let command =
                kiapi::common::commands::EndCommit::decode(message.value.as_slice()).unwrap();
            captured_actions.lock().unwrap().push(command.action());
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )))
        }
    });
    let client = KiCadIpcClient::new(&mock.url);

    let error = client
        .run_commit::<()>("test transaction", |_| anyhow::bail!("second step failed"))
        .unwrap_err()
        .to_string();

    assert!(error.contains("changes dropped"), "{error}");
    assert_eq!(
        *actions.lock().unwrap(),
        vec![kiapi::common::commands::CommitAction::CmaDrop]
    );
}

/// KiCad 10.0.8 refuses `BeginCommit` and `EndCommit` without a document
/// header while more than one editor is open ("BeginCommit without a document
/// specified is not allowed when multiple editors are open"). Once a board is
/// bound, both name it; an unbound client sends none, as before.
#[test]
fn commits_name_the_bound_board_in_their_header() {
    let headers = Arc::new(Mutex::new(Vec::new()));
    let captured = headers.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request message");
        let name = message.type_url.rsplit('.').next().unwrap().to_string();
        match name.as_str() {
            "GetOpenDocuments" => Some(open_board_response()),
            "BeginCommit" => {
                let command =
                    kiapi::common::commands::BeginCommit::decode(message.value.as_slice()).unwrap();
                captured.lock().unwrap().push((name, command.header));
                Some(reply_with(builders::pack_any(
                    &kiapi::common::commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "commit-1".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )))
            }
            "EndCommit" => {
                let command =
                    kiapi::common::commands::EndCommit::decode(message.value.as_slice()).unwrap();
                captured.lock().unwrap().push((name, command.header));
                Some(reply_with(builders::pack_any(
                    &kiapi::common::commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )))
            }
            other => panic!("unexpected command {other}"),
        }
    });
    let client = KiCadIpcClient::new(&mock.url);

    client
        .run_commit("unbound", |_| Ok(()))
        .expect("an unbound commit");
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");
    client
        .run_commit("bound", |_| Ok(()))
        .expect("a bound commit");

    let headers = headers.lock().unwrap();
    let documents: Vec<(&str, Option<&kiapi::common::types::DocumentSpecifier>)> = headers
        .iter()
        .map(|(name, header)| {
            (
                name.as_str(),
                header.as_ref().and_then(|header| header.document.as_ref()),
            )
        })
        .collect();
    assert_eq!(
        documents,
        vec![
            ("BeginCommit", None),
            ("EndCommit", None),
            ("BeginCommit", Some(&document)),
            ("EndCommit", Some(&document)),
        ]
    );
}

#[test]
fn uncertain_batch_does_not_send_a_blind_drop_or_publish() {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let observed = commands.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.unwrap();
        observed.lock().unwrap().push(message.type_url.clone());
        if message.type_url.ends_with("BeginCommit") {
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "uncertain-commit".into(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            )))
        } else {
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )))
        }
    });
    let error = KiCadIpcClient::new(&mock.url)
        .run_commit::<()>("uncertain", |_| {
            Err(
                anyhow::Error::new(copperpour_ipc::client::IpcOutcomeUnknown {
                    command: "CreateItems".into(),
                    reason: "receive timed out".into(),
                })
                .context("original operation"),
            )
        })
        .unwrap_err();
    let failure = copperpour_ipc::IpcFailure::from_error(error);
    assert!(
        matches!(failure, copperpour_ipc::IpcFailure::Uncertain(_)),
        "{failure:?}"
    );
    assert!(failure.message().contains("uncertain-commit"));
    assert!(failure.message().contains("original operation"));
    let observed = commands.lock().unwrap();
    assert_eq!(
        observed.len(),
        1,
        "no EndCommit after uncertain mutation: {observed:?}"
    );
}

#[test]
fn failed_drop_keeps_original_error_and_reports_unknown() {
    let mock = spawn_mock(|request| {
        let message = request.message.unwrap();
        if message.type_url.ends_with("BeginCommit") {
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "failed-drop".into(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            )))
        } else {
            Some(kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
                    error_message: "drop refused".into(),
                }),
                ..ok_response()
            })
        }
    });
    let error = KiCadIpcClient::new(&mock.url)
        .run_commit::<()>("failed", |_| anyhow::bail!("original create failure"))
        .unwrap_err();
    let failure = copperpour_ipc::IpcFailure::from_error(error);
    assert!(
        matches!(failure, copperpour_ipc::IpcFailure::Uncertain(_)),
        "{failure:?}"
    );
    assert!(failure.message().contains("original create failure"));
    assert!(failure.message().contains("drop refused"));
}

#[test]
fn uncertain_publish_is_not_followed_by_drop_and_success_publishes_once() {
    for uncertain_publish in [false, true] {
        let actions = Arc::new(Mutex::new(Vec::new()));
        let observed = actions.clone();
        let mock = spawn_mock(move |request| {
            let message = request.message.unwrap();
            if message.type_url.ends_with("BeginCommit") {
                Some(reply_with(builders::pack_any(
                    &kiapi::common::commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "publish-commit".into(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )))
            } else {
                let command =
                    kiapi::common::commands::EndCommit::decode(message.value.as_slice()).unwrap();
                observed.lock().unwrap().push(command.action());
                if uncertain_publish {
                    Some(kiapi::common::ApiResponse {
                        status: None,
                        header: None,
                        message: None,
                    })
                } else {
                    Some(reply_with(builders::pack_any(
                        &kiapi::common::commands::EndCommitResponse {},
                        "kiapi.common.commands.EndCommitResponse",
                    )))
                }
            }
        });
        let result = KiCadIpcClient::new(&mock.url).run_commit("publish", |_| Ok(42));
        if uncertain_publish {
            let failure = copperpour_ipc::IpcFailure::from_error(result.unwrap_err());
            assert!(
                matches!(failure, copperpour_ipc::IpcFailure::Uncertain(_)),
                "{failure:?}"
            );
            assert!(failure.message().contains("publish-commit"));
        } else {
            assert_eq!(result.unwrap(), 42);
        }
        assert_eq!(
            *actions.lock().unwrap(),
            vec![kiapi::common::commands::CommitAction::CmaCommit]
        );
    }
}

// ─── IpcFailure classification ────────────────────────────────────────────────
//
// The file-editing fallback in copperpour-core is gated on this classification:
// only a transport that never delivered the request may fall back, and the
// decision must come from the typed marker, never from matching error text
// (Copilot flagged substring matching three times on PR #66).

#[test]
fn an_unconfigured_socket_classifies_as_unreachable() {
    if std::env::var("KICAD_API_SOCKET").is_ok() {
        eprintln!("SKIP: KICAD_API_SOCKET set in environment");
        return;
    }
    let client = KiCadIpcClient::new("");
    let failure = copperpour_ipc::IpcFailure::from_error(client.get_open_documents().unwrap_err());
    assert!(
        matches!(failure, copperpour_ipc::IpcFailure::Unreachable { .. }),
        "unexpected classification: {failure:?}"
    );
}

#[test]
fn a_dead_endpoint_classifies_as_unreachable() {
    let client = KiCadIpcClient::new("tcp://127.0.0.1:1");
    let failure = copperpour_ipc::IpcFailure::from_error(client.get_open_documents().unwrap_err());
    assert!(
        matches!(failure, copperpour_ipc::IpcFailure::Unreachable { .. }),
        "unexpected classification: {failure:?}"
    );
}

#[test]
fn a_live_kicad_that_says_no_classifies_as_rejected() {
    let mock = spawn_mock(|_req| {
        Some(kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
                error_message: "no board open".to_string(),
            }),
            header: None,
            message: None,
        })
    });
    let client = KiCadIpcClient::new(&mock.url);
    let failure = copperpour_ipc::IpcFailure::from_error(client.get_open_documents().unwrap_err());
    assert!(
        matches!(failure, copperpour_ipc::IpcFailure::Rejected { .. }),
        "a completed round-trip must never classify as unreachable: {failure:?}"
    );
    assert!(failure.message().contains("no board open"), "{failure:?}");
}

/// A KiCad holding some other project has rejected nothing — it was asked
/// about a board it does not have. Classifying that as `Rejected` made every
/// board-file write refuse itself while KiCad sat on an unrelated project.
#[test]
fn a_kicad_holding_another_board_classifies_as_not_open() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        Some(ok_response())
    });
    let client = KiCadIpcClient::new(&mock.url);
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .find_open_board(&mock_board("other.kicad_pcb"))
            .unwrap_err(),
    );
    assert!(
        matches!(
            failure,
            copperpour_ipc::IpcFailure::Target {
                error: copperpour_ipc::BoardTargetError::WrongDocument { .. },
                ..
            }
        ),
        "unexpected classification: {failure:?}"
    );
    assert!(failure.message().contains("test.kicad_pcb"), "{failure:?}");
}

#[test]
fn a_kicad_with_nothing_open_classifies_as_not_open() {
    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(reply_with(builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse { documents: vec![] },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        Some(ok_response())
    });
    let client = KiCadIpcClient::new(&mock.url);
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .find_open_board(&mock_board("test.kicad_pcb"))
            .unwrap_err(),
    );
    assert!(
        matches!(
            failure,
            copperpour_ipc::IpcFailure::Target {
                error: copperpour_ipc::BoardTargetError::NoOpenDocuments { .. },
                ..
            }
        ),
        "unexpected classification: {failure:?}"
    );
}

/// The regression the recv timeout exists for: a server that accepts the
/// request and never replies. The predecessor project hung >600 s here; the
/// client must give up at its recv timeout instead.
///
/// Ignored by default: it necessarily takes the full 30 s recv timeout.
/// Run explicitly with: cargo test -p copperpour-ipc -- --ignored
#[test]
#[ignore = "takes ~30s (full recv timeout) by design"]
fn wedged_server_times_out_instead_of_hanging() {
    let mock = spawn_mock(|_req| None); // accept, never respond

    let client = KiCadIpcClient::new(&mock.url);
    let start = std::time::Instant::now();
    let result = client.get_open_documents();
    assert!(result.is_err(), "expected timeout error");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_secs(25) && elapsed < Duration::from_secs(60),
        "expected ~30s recv timeout, got {elapsed:?}"
    );
}

// ─── Multi-board document targeting ──────────────────────────────────────────
//
// Live verification caught this: with the user's own project focused and the
// target board open behind it, first-document targeting either fails or
// mutates the wrong board. place_footprint must address the document whose
// path matches the request.

#[test]
fn placement_targets_the_named_board_among_several_open() {
    use std::sync::{Arc, Mutex};
    let captured: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![
                    doc_for("other-project.kicad_pcb"),
                    doc_for("target.kicad_pcb"),
                ],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if message.type_url.ends_with("GetItems") {
            let request =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            record_doc(&captured_in_mock, &request.header);
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: vec![],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("CreateItems") {
            let request =
                kiapi::common::commands::CreateItems::decode(message.value.as_slice()).unwrap();
            record_doc(&captured_in_mock, &request.header);
            // Fail fast after capturing the header; the assertion below is
            // about WHICH board the create addressed, not the outcome.
            return Some(kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsBadRequest as i32,
                    error_message: "stop here".to_string(),
                }),
                header: None,
                message: None,
            });
        }
        Some(ok_response())
    });

    let client = KiCadIpcClient::new(&mock.url);
    let _ = client.place_footprint(
        &mock_board("target.kicad_pcb"),
        "Resistor_SMD:R_0402",
        "R1",
        "R_0402",
        &[],
        &[],
        &copperpour_ipc::IpcFieldPlacement::default(),
        10.0,
        20.0,
        0.0,
        "F.Cu",
    );

    let addressed = captured
        .lock()
        .unwrap()
        .take()
        .expect("a command carried a document");
    assert_eq!(
        addressed, "target.kicad_pcb",
        "commands must address the requested board, not the first open one"
    );
}

/// The absolute path a caller asks about, for a board the mock reports open.
fn mock_board(filename: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(mock_project_dir()).join(filename)
}

#[test]
fn generic_read_and_write_helpers_keep_the_bound_named_board() {
    let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let captured_in_mock = captured.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![doc_for("other.kicad_pcb"), doc_for("target.kicad_pcb")],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if message.type_url.ends_with("GetItems") {
            let command =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            let document = command.header.unwrap().document.unwrap();
            captured_in_mock
                .lock()
                .unwrap()
                .push(("read".to_string(), board_filename(&document)));
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: Vec::new(),
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("CreateItems") {
            let command =
                kiapi::common::commands::CreateItems::decode(message.value.as_slice()).unwrap();
            let document = command.header.unwrap().document.unwrap();
            captured_in_mock
                .lock()
                .unwrap()
                .push(("write".to_string(), board_filename(&document)));
            let response = kiapi::common::commands::CreateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                created_items: vec![creation_result(
                    kiapi::common::commands::ItemStatusCode::IscOk,
                    "",
                )],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.CreateItemsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .expect("bind target");
    client
        .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)
        .expect("generic read");
    client
        .create_items(vec![any_item()])
        .expect("generic write");

    assert_eq!(
        *captured.lock().unwrap(),
        [
            ("read".to_string(), "target.kicad_pcb".to_string()),
            ("write".to_string(), "target.kicad_pcb".to_string()),
        ]
    );
}

#[test]
fn zero_wrong_and_duplicate_open_document_sets_are_typed_target_failures() {
    let cases = [
        (Vec::new(), "no_open", mock_board("target.kicad_pcb")),
        (
            vec![doc_for("other.kicad_pcb")],
            "wrong",
            mock_board("target.kicad_pcb"),
        ),
        (
            vec![doc_for("target.kicad_pcb"), doc_for("target.kicad_pcb")],
            "ambiguous",
            mock_board("target.kicad_pcb"),
        ),
    ];

    for (documents, expected, requested) in cases {
        let mock = spawn_mock(move |request| {
            let message = request.message.expect("request must pack a command");
            assert!(message.type_url.ends_with("GetOpenDocuments"));
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: documents.clone(),
            };
            Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )))
        });
        let client = KiCadIpcClient::new(&mock.url);
        let failure = copperpour_ipc::IpcFailure::from_error(
            client
                .find_open_board(&requested)
                .expect_err("target selection must refuse"),
        );
        match (expected, failure) {
            (
                "no_open",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::NoOpenDocuments { .. },
                    ..
                },
            )
            | (
                "wrong",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::WrongDocument { .. },
                    ..
                },
            )
            | (
                "ambiguous",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::AmbiguousDocument { .. },
                    ..
                },
            ) => {}
            (_, other) => panic!("unexpected target classification: {other:?}"),
        }
    }
}

#[test]
fn a_bound_document_disappearing_before_a_generic_command_is_stale() {
    let observations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observations_in_mock = observations.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        assert!(message.type_url.ends_with("GetOpenDocuments"));
        let count = observations_in_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let response = kiapi::common::commands::GetOpenDocumentsResponse {
            documents: if count == 0 {
                vec![doc_for("target.kicad_pcb")]
            } else {
                vec![doc_for("other.kicad_pcb")]
            },
        };
        Some(reply_with(builders::pack_any(
            &response,
            "kiapi.common.commands.GetOpenDocumentsResponse",
        )))
    });

    let client = KiCadIpcClient::new(&mock.url);
    client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .expect("initial target binding");
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)
            .expect_err("closed bound document must refuse before GetItems"),
    );
    assert!(matches!(
        failure,
        copperpour_ipc::IpcFailure::Target {
            error: copperpour_ipc::BoardTargetError::StaleDocument { .. },
            ..
        }
    ));
    assert_eq!(observations.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// A board bound without a requested path is bound by its resolved identity,
/// which on Windows is `\\?\C:\…`. The stale refusal names both boards as a
/// user can paste them back (#673).
#[test]
fn a_stale_refusal_names_an_implicitly_bound_board_without_the_verbatim_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.kicad_pcb");
    std::fs::write(&target, "(kicad_pcb)").unwrap();
    let target_name = target.to_str().unwrap().to_string();
    let observations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observations_in_mock = observations.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if !message.type_url.ends_with("GetOpenDocuments") {
            return Some(ok_response());
        }
        let count = observations_in_mock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut document = doc_for("other.kicad_pcb");
        if count == 0 {
            document.identifier = Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    target_name.clone(),
                ),
            );
        }
        let response = kiapi::common::commands::GetOpenDocumentsResponse {
            documents: vec![document],
        };
        Some(reply_with(builders::pack_any(
            &response,
            "kiapi.common.commands.GetOpenDocumentsResponse",
        )))
    });

    let client = KiCadIpcClient::new(&mock.url);
    let _ = client.get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint);
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)
            .expect_err("a closed bound board must refuse"),
    );
    let copperpour_ipc::IpcFailure::Target {
        error:
            copperpour_ipc::BoardTargetError::StaleDocument {
                requested,
                previously_bound,
                ..
            },
        ..
    } = failure
    else {
        panic!("unexpected classification: {failure:?}");
    };
    let resolved = target.canonicalize().unwrap();
    for shown in [&requested, &previously_bound] {
        assert!(!shown.starts_with(r"\\?\"), "{shown}");
        assert_eq!(
            std::path::Path::new(shown).canonicalize().unwrap(),
            resolved
        );
    }
}

fn board_filename(document: &kiapi::common::types::DocumentSpecifier) -> String {
    match document.identifier.as_ref() {
        Some(kiapi::common::types::document_specifier::Identifier::BoardFilename(name)) => {
            name.clone()
        }
        other => panic!("expected board filename, got {other:?}"),
    }
}

fn record_doc(
    slot: &std::sync::Arc<std::sync::Mutex<Option<String>>>,
    header: &Option<kiapi::common::types::ItemHeader>,
) {
    if let Some(kiapi::common::types::document_specifier::Identifier::BoardFilename(name)) = header
        .as_ref()
        .and_then(|h| h.document.as_ref())
        .and_then(|d| d.identifier.as_ref())
    {
        let mut slot = slot.lock().unwrap();
        if slot.is_none() {
            *slot = Some(name.clone());
        }
    }
}

fn record_every_doc(
    slot: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    header: &Option<kiapi::common::types::ItemHeader>,
) {
    if let Some(kiapi::common::types::document_specifier::Identifier::BoardFilename(name)) = header
        .as_ref()
        .and_then(|h| h.document.as_ref())
        .and_then(|d| d.identifier.as_ref())
    {
        slot.lock().unwrap().push(name.clone());
    }
}

// --- #244: a pad must never be mistaken for a graphic --------------------

/// A footprint carrying one pad and one silkscreen line, both with KIIDs, as
/// KiCad would send it.
fn footprint_with_a_pad_and_a_line(pad_uuid: &str, line_uuid: &str) -> prost_types::Any {
    let item = KiCadIpcClient::build_footprint_item(
        "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm",
        "U1",
        "NE555",
        &[copperpour_ipc::IpcPadDefinition {
            number: "1".to_string(),
            pad_type: "smd".to_string(),
            shape: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            rotation: 0.0,
            size_x: 1.0,
            size_y: 1.0,
            drill_x: None,
            drill_y: None,
            drill_oval: false,
            layers: vec!["F.Cu".to_string()],
            roundrect_ratio: 0.0,
            metadata: Default::default(),
            custom: None,
        }],
        &[copperpour_ipc::IpcGraphicDefinition::Poly {
            points: vec![(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0)],
            layer: "F.SilkS".to_string(),
            width: 0.12,
            line_style: copperpour_ipc::IpcLineStyle::Solid,
            filled: false,
            solder_mask: None,
        }],
        &copperpour_ipc::IpcFieldPlacement::default(),
        10.0,
        10.0,
        0.0,
        "F.Cu",
    )
    .unwrap();

    let mut fp = kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
    for child in &mut fp.definition.as_mut().unwrap().items {
        let id = Some(kiapi::common::types::Kiid {
            value: if builders::any_is(child, "kiapi.board.types.Pad") {
                pad_uuid.to_string()
            } else {
                line_uuid.to_string()
            },
        });
        if builders::any_is(child, "kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(child.value.as_slice()).unwrap();
            pad.id = id;
            *child = builders::pack_any(&pad, "kiapi.board.types.Pad");
        } else if builders::any_is(child, "kiapi.board.types.BoardGraphicShape") {
            let mut shape =
                kiapi::board::types::BoardGraphicShape::decode(child.value.as_slice()).unwrap();
            shape.id = id;
            *child = builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
        }
    }
    builders::pack_any(&fp, "kiapi.board.types.FootprintInstance")
}

/// Asking to edit a graphic by a *pad's* uuid must refuse, and must not send
/// an UpdateItems — while the real graphic on the same footprint stays
/// editable, so the refusal is selective and not a blanket failure.
///
/// Note what this does and does not prove. It passes with #244's type-URL
/// check removed, because `Pad.id` is tag 1 and `BoardGraphicShape.id` is
/// tag 4: a pad's KIID does not land in `shape.id`, so the uuid never matches
/// and the pad is unreachable by this path today anyway. The type check is
/// there so that stays true when KiCad renumbers a field, and this test pins
/// the caller-visible contract rather than the guard.
#[test]
fn a_pads_uuid_is_never_accepted_as_a_graphic_to_edit() {
    let updates: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let seen = updates.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("GetItems") {
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: vec![footprint_with_a_pad_and_a_line("pad-kiid", "line-kiid")],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("UpdateItems") {
            *seen.lock().unwrap() += 1;
            let response = kiapi::common::commands::UpdateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                        error_message: String::new(),
                    }),
                    item: None,
                }],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.UpdateItemsResponse",
            )));
        }
        Some(ok_response())
    });

    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .set_footprint_graphic_points("U1", "pad-kiid", &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)])
        .expect_err("a pad is not a graphic")
        .to_string();

    assert!(
        error.contains("pad-kiid") && error.contains("not found"),
        "must refuse by uuid: {error}"
    );
    assert_eq!(
        *updates.lock().unwrap(),
        0,
        "a refused edit must not write to the board"
    );

    // The real graphic on the same footprint still resolves, so the guard
    // refuses the pad rather than refusing everything.
    client
        .set_footprint_graphic_points("U1", "line-kiid", &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)])
        .expect("the actual graphic is still editable");
    assert_eq!(*updates.lock().unwrap(), 1);
}

// ─── Reading pads back from the live board ───────────────────────────────────
//
// The board file is the last save, so a footprint placed through IPC has no
// pads on disk until the user presses Ctrl+S. Reading them over IPC is what
// lets a caller place a part and immediately measure it.

fn pad_at(number: &str, x_mm: f64, y_mm: f64, net: &str) -> prost_types::Any {
    builders::pack_any(
        &kiapi::board::types::Pad {
            number: number.to_string(),
            position: Some(builders::vec2(x_mm, y_mm)),
            net: Some(kiapi::board::types::Net {
                code: None,
                name: net.to_string(),
            }),
            pad_stack: Some(kiapi::board::types::PadStack {
                layers: vec![
                    kiapi::board::types::BoardLayer::BlFCu as i32,
                    kiapi::board::types::BoardLayer::BlFPaste as i32,
                    kiapi::board::types::BoardLayer::BlFMask as i32,
                ],
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    )
}

fn footprint_with_pads(reference: &str, pads: Vec<prost_types::Any>) -> prost_types::Any {
    let mut items = pads;
    // A non-pad child must be skipped rather than decoded as a pad.
    items.push(builders::pack_any(
        &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0),
        "kiapi.board.types.BoardGraphicShape",
    ));
    builders::pack_any(
        &kiapi::board::types::FootprintInstance {
            position: Some(builders::vec2(100.0, 100.0)),
            reference_field: Some(kiapi::board::types::Field {
                name: "Reference".to_string(),
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: reference.to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.FootprintInstance",
    )
}

fn spawn_kicad_holding_items(items: Vec<prost_types::Any>) -> MockKicad {
    spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("GetItems") {
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: items.clone(),
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        Some(ok_response())
    })
}

#[test]
fn footprint_pads_come_back_in_board_coordinates_with_their_nets() {
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads(
        "U1",
        vec![
            pad_at("A4", 101.155, 66.11, "/VBUS"),
            pad_at("A5", 102.155, 66.11, ""),
        ],
    )]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    let pads = client
        .get_footprint_pads_in(document, "U1")
        .expect("pad read")
        .expect("U1 is on the board");

    assert_eq!(pads.len(), 2, "the silk segment must not decode as a pad");
    assert_eq!(pads[0].number, "A4");
    assert_eq!(pads[0].x, 101.155);
    assert_eq!(pads[0].y, 66.11);
    assert_eq!(pads[0].net, "/VBUS");
    assert_eq!(pads[0].layers, vec!["F.Cu", "F.Paste", "F.Mask"]);
    // KiCad names no net on an unconnected pad; "" is that, not a read failure.
    assert_eq!(pads[1].net, "");
}

#[test]
fn an_unreadable_live_pad_is_reported_instead_of_silently_dropped() {
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads(
        "U1",
        vec![prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Pad".to_string(),
            value: vec![0xff],
        }],
    )]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    let error = client
        .get_footprint_pads_in(document, "U1")
        .expect_err("malformed pad data must fail the read");
    assert!(error.to_string().contains("unreadable pad"), "{error:#}");
}

#[test]
fn a_live_pad_without_a_position_is_reported_instead_of_fabricated_at_zero() {
    let pad = builders::pack_any(
        &kiapi::board::types::Pad {
            number: "1".to_string(),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    );
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads("U1", vec![pad])]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    let error = client
        .get_footprint_pads_in(document, "U1")
        .expect_err("missing coordinates must fail the read");
    assert!(error.to_string().contains("has no position"), "{error:#}");
}

#[test]
fn a_footprint_absent_from_the_live_board_reads_as_none() {
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads(
        "U1",
        vec![pad_at("1", 1.0, 2.0, "GND")],
    )]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    assert!(
        client
            .get_footprint_pads_in(document, "R99")
            .expect("pad read")
            .is_none()
    );
}

#[test]
fn an_empty_reference_does_not_match_an_unreferenced_footprint() {
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads(
        "",
        vec![pad_at("1", 1.0, 2.0, "GND")],
    )]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    assert!(
        client
            .get_footprint_pads_in(document, "")
            .expect("pad read")
            .is_none()
    );
}

#[test]
fn a_valid_empty_footprint_inventory_reads_as_none() {
    let mock = spawn_kicad_holding_items(vec![]);
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    assert!(
        client
            .get_footprint_pads_in(document, "R1")
            .expect("valid empty inventory")
            .is_none()
    );
}

#[test]
fn footprint_pad_lookup_refuses_incomplete_or_invalid_get_items_evidence() {
    let cases = [
        ("absent payload", None, "no GetItems response payload", None),
        (
            "wrong response type",
            Some(builders::pack_any(
                &kiapi::common::commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )),
            "unexpected GetItems response type",
            None,
        ),
        (
            "unexpected inventory item type",
            Some(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![builders::pack_any(
                        &kiapi::board::types::Track::default(),
                        "kiapi.board.types.Track",
                    )],
                },
                "kiapi.common.commands.GetItemsResponse",
            )),
            "unexpected inventory item type",
            None,
        ),
        (
            "unreadable footprint instance",
            Some(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![prost_types::Any {
                        type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance"
                            .to_string(),
                        value: vec![0xff],
                    }],
                },
                "kiapi.common.commands.GetItemsResponse",
            )),
            "Cannot read footprint inventory",
            None,
        ),
    ];

    use kiapi::common::types::ItemRequestStatus;
    let failed_statuses = [
        (
            ItemRequestStatus::IrsDocumentNotFound as i32,
            "IRS_DOCUMENT_NOT_FOUND",
            Some("IRS_DOCUMENT_NOT_FOUND"),
        ),
        (ItemRequestStatus::IrsUnknown as i32, "IRS_UNKNOWN", None),
        (i32::MAX, "IRS_UNKNOWN", None),
    ]
    .map(|(status, diagnostic, expected_status)| {
        (
            "failed item request",
            Some(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status,
                    items: vec![],
                },
                "kiapi.common.commands.GetItemsResponse",
            )),
            diagnostic,
            expected_status,
        )
    });
    for (label, reply_body, expected_fragment, expected_status) in
        cases.into_iter().chain(failed_statuses)
    {
        let mock = spawn_mock(move |request| {
            let message = request.message.expect("request must pack a command");
            if message.type_url.ends_with("GetOpenDocuments") {
                let response = kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![doc_for("test.kicad_pcb")],
                };
                return Some(reply_with(builders::pack_any(
                    &response,
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )));
            }
            if message.type_url.ends_with("GetItems") {
                return Some(match reply_body.clone() {
                    Some(body) => reply_with(body),
                    None => ok_response(),
                });
            }
            Some(ok_response())
        });

        let client = KiCadIpcClient::new(&mock.url);
        let document = client
            .find_open_board(&mock_board("test.kicad_pcb"))
            .expect("the mock holds test.kicad_pcb");

        let error = client
            .get_footprint_pads_in(document, "R1")
            .expect_err(&format!(
                "{label}: incomplete evidence must not read as None"
            ));
        let failure = copperpour_ipc::IpcFailure::from_error(error);
        let copperpour_ipc::IpcFailure::Preflight(refusal) = failure else {
            panic!("{label}: expected PreflightRefusal, got {failure:?}");
        };
        assert_eq!(refusal.kicad_status.as_deref(), expected_status, "{label}");
        assert_eq!(
            refusal.cause,
            copperpour_ipc::PreflightCause::CheckIncomplete,
            "{label}: {refusal:?}"
        );
        assert!(
            refusal.reason.contains(expected_fragment),
            "{label}: expected '{expected_fragment}' in '{}'",
            refusal.reason
        );
    }
}

#[test]
fn footprint_pad_lookup_preserves_get_items_api_rejection() {
    use copperpour_ipc::IpcFailure;
    use kiapi::common::ApiStatusCode;

    let mock = spawn_mock(|request| {
        let message = request.message.expect("request must pack a command");
        match message.type_url.rsplit('/').next().unwrap() {
            "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
            "kiapi.common.commands.GetItems" => Some(unsupported_response(ApiStatusCode::AsBusy)),
            command => panic!("unexpected command: {command}"),
        }
    });
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    let failure = IpcFailure::from_error(
        client
            .get_footprint_pads_in(document, "R1")
            .expect_err("GetItems API rejection must fail the pad lookup"),
    );
    let IpcFailure::Rejected { status, .. } = failure else {
        panic!("expected an API rejection, got {failure:?}");
    };
    assert_eq!(status.as_deref(), Some("AS_BUSY"));
}

#[test]
fn pad_reads_target_the_named_board_among_several_open() {
    let captured: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![
                    doc_for("other-project.kicad_pcb"),
                    doc_for("target.kicad_pcb"),
                ],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if message.type_url.ends_with("GetItems") {
            let request =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            record_doc(&captured_in_mock, &request.header);
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: vec![],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        Some(ok_response())
    });

    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .expect("target.kicad_pcb is open");
    let _ = client.get_footprint_pads_in(document, "R1");

    let addressed = captured
        .lock()
        .unwrap()
        .take()
        .expect("a command carried a document");
    assert_eq!(
        addressed, "target.kicad_pcb",
        "a read must answer about the requested board, not the first open one"
    );
}

fn kiid(value: &str) -> kiapi::common::types::Kiid {
    kiapi::common::types::Kiid {
        value: value.to_string(),
    }
}

#[test]
fn board_graphics_come_back_with_their_kind_layer_and_identifier() {
    let mut segment = builders::board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 100.0, 0.0);
    segment.id = Some(kiid("edge-top"));
    let mut text = builders::board_text("F.SilkS", "REV A", 10.0, 20.0, 1.0, 0.0, false);
    text.id = Some(kiid("silk-text"));

    // One request asks for four object types, so KiCad answers with a single
    // mixed list. protobuf decoding is lenient enough to turn the text into an
    // empty shape, so the reader has to dispatch on the type_url.
    let mock = spawn_kicad_holding_items(vec![
        builders::pack_any(&segment, "kiapi.board.types.BoardGraphicShape"),
        builders::pack_any(&text, "kiapi.board.types.BoardText"),
    ]);

    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("the mock holds test.kicad_pcb");

    let graphics = client
        .get_board_graphics_in(document)
        .expect("graphics read");

    assert_eq!(graphics.len(), 2, "the text must be read once, as text");
    assert_eq!(graphics[0].uuid, "edge-top");
    assert_eq!(graphics[0].kind, "line");
    assert_eq!(graphics[0].layer, "Edge.Cuts");
    assert_eq!(
        graphics[0].origin.as_ref().map(|p| (p.x, p.y)),
        Some((0.0, 0.0))
    );
    assert_eq!(graphics[1].uuid, "silk-text");
    assert_eq!(graphics[1].kind, "text");
    assert_eq!(graphics[1].layer, "F.SilkS");
    assert_eq!(
        graphics[1].origin.as_ref().map(|p| (p.x, p.y)),
        Some((10.0, 20.0))
    );
}

#[test]
fn deletes_target_the_named_board_among_several_open() {
    let captured: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![
                    doc_for("other-project.kicad_pcb"),
                    doc_for("target.kicad_pcb"),
                ],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if message.type_url.ends_with("DeleteItems") {
            let request =
                kiapi::common::commands::DeleteItems::decode(message.value.as_slice()).unwrap();
            record_doc(&captured_in_mock, &request.header);
            let response = kiapi::common::commands::DeleteItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                deleted_items: vec![],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.DeleteItemsResponse",
            )));
        }
        Some(ok_response())
    });

    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .expect("target.kicad_pcb is open");
    client
        .delete_items_in(document, vec!["edge-top".to_string()])
        .expect("delete");

    let addressed = captured
        .lock()
        .unwrap()
        .take()
        .expect("the delete carried a document");
    assert_eq!(
        addressed, "target.kicad_pcb",
        "a delete must act on the requested board, not the first open one"
    );
}

#[test]
fn verified_trace_delete_refuses_a_non_trace_before_delete_items() {
    let delete_was_sent = Arc::new(Mutex::new(false));
    let delete_was_sent_in_mock = delete_was_sent.clone();
    // The payload is deliberately wire-compatible while the declared type is
    // a Via. Protobuf decoding is permissive, so the reader must discriminate
    // on type_url before interpreting bytes as a trace segment.
    let mut non_trace = builders::build_track("GND", 7, "F.Cu", 0.25, 1.0, 2.0, 3.0, 4.0);
    non_trace.id = Some(kiapi::common::types::Kiid {
        value: "via-or-zone".to_string(),
    });
    let packed_non_trace = builders::pack_any(&non_trace, "kiapi.board.types.Via");

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("GetItems") {
            let request =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            assert_eq!(
                request.types,
                vec![kiapi::common::types::KiCadObjectType::KotPcbTrace as i32]
            );
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: vec![packed_non_trace.clone()],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("DeleteItems") {
            *delete_was_sent_in_mock.lock().unwrap() = true;
            panic!("a UUID absent from the trace set must never be sent for deletion");
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .delete_trace_segment_verified(&mock_board("test.kicad_pcb"), "via-or-zone")
        .expect_err("a wrong-kind inventory is not evidence of an absent trace");

    let refusal = copperpour_ipc::PreflightRefusal::from_error(&error).unwrap();
    assert!(refusal.reason.contains("unexpected inventory item type"));
    assert!(!*delete_was_sent.lock().unwrap());
}

#[test]
fn verified_trace_delete_targets_one_board_and_returns_observed_preimage() {
    let deleted = Arc::new(Mutex::new(false));
    let deleted_in_mock = deleted.clone();
    let addressed = Arc::new(Mutex::new(Vec::<String>::new()));
    let addressed_in_mock = addressed.clone();

    let mut track = builders::build_track("GND", 7, "F.Cu", 0.4, 1.0, 2.0, 3.0, 4.0);
    track.id = Some(kiapi::common::types::Kiid {
        value: "segment-1".to_string(),
    });
    let packed_track = builders::pack_any(&track, "kiapi.board.types.Track");

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let response = kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![doc_for("other.kicad_pcb"), doc_for("target.kicad_pcb")],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if message.type_url.ends_with("GetItems") {
            let request =
                kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
            record_every_doc(&addressed_in_mock, &request.header);
            let items = if *deleted_in_mock.lock().unwrap() {
                vec![]
            } else {
                vec![packed_track.clone()]
            };
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items,
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("DeleteItems") {
            let request =
                kiapi::common::commands::DeleteItems::decode(message.value.as_slice()).unwrap();
            record_every_doc(&addressed_in_mock, &request.header);
            assert_eq!(
                request
                    .item_ids
                    .iter()
                    .map(|id| id.value.as_str())
                    .collect::<Vec<_>>(),
                vec!["segment-1"]
            );
            *deleted_in_mock.lock().unwrap() = true;
            let response = kiapi::common::commands::DeleteItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                deleted_items: vec![],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.DeleteItemsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    let observed = client
        .delete_trace_segment_verified(&mock_board("target.kicad_pcb"), "segment-1")
        .expect("verified deletion")
        .expect("the segment existed");

    assert_eq!(observed.uuid, "segment-1");
    assert_eq!(observed.net_name, "GND");
    assert_eq!(observed.layer, "F.Cu");
    assert_eq!(observed.width, 0.4);
    assert_eq!((observed.start.x, observed.start.y), (1.0, 2.0));
    assert_eq!((observed.end.x, observed.end.y), (3.0, 4.0));
    assert!(*deleted.lock().unwrap());
    assert_eq!(
        *addressed.lock().unwrap(),
        vec!["target.kicad_pcb", "target.kicad_pcb", "target.kicad_pcb"]
    );
}

#[test]
fn verified_trace_delete_refuses_success_when_readback_still_contains_the_segment() {
    let mut track = builders::build_track("GND", 7, "F.Cu", 0.25, 1.0, 2.0, 3.0, 4.0);
    track.id = Some(kiapi::common::types::Kiid {
        value: "segment-1".to_string(),
    });
    let packed_track = builders::pack_any(&track, "kiapi.board.types.Track");

    let mock = spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_board_response());
        }
        if message.type_url.ends_with("GetItems") {
            let response = kiapi::common::commands::GetItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                items: vec![packed_track.clone()],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if message.type_url.ends_with("DeleteItems") {
            let response = kiapi::common::commands::DeleteItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                deleted_items: vec![],
            };
            return Some(reply_with(builders::pack_any(
                &response,
                "kiapi.common.commands.DeleteItemsResponse",
            )));
        }
        panic!("unexpected command {}", message.type_url);
    });

    let client = KiCadIpcClient::new(&mock.url);
    let error = client
        .delete_trace_segment_verified(&mock_board("test.kicad_pcb"), "segment-1")
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("trace is still present") && error.contains("segment-1"),
        "{error}"
    );
}

#[test]
fn footprint_delete_distinguishes_a_failed_second_lookup_from_absence() {
    use kiapi::common::{commands, types::ItemRequestStatus};
    for (valid_before, valid_after, deletes_expected) in
        [(true, true, 1), (true, false, 1), (false, true, 0)]
    {
        let deletes = Arc::new(Mutex::new(0));
        let calls = deletes.clone();
        let mock = spawn_mock(move |request| {
            let command = request.message.unwrap();
            match builders::any_type_name(&command) {
                "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
                "kiapi.common.commands.GetItems" => {
                    let after = *calls.lock().unwrap() > 0;
                    if !(if after { valid_after } else { valid_before }) {
                        return Some(ok_response());
                    }
                    Some(reply_with(builders::pack_any(
                        &commands::GetItemsResponse {
                            header: None,
                            status: ItemRequestStatus::IrsOk as i32,
                            items: if after {
                                vec![]
                            } else {
                                vec![builders::pack_any(
                                    &kicad_footprint("original-kiid", "R1"),
                                    "kiapi.board.types.FootprintInstance",
                                )]
                            },
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )))
                }
                "kiapi.common.commands.DeleteItems" => {
                    let delete = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                    assert_eq!(delete.item_ids[0].value, "original-kiid");
                    *calls.lock().unwrap() += 1;
                    Some(reply_with(builders::pack_any(
                        &commands::DeleteItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    )))
                }
                other => panic!("unexpected {other}"),
            }
        });
        let result = KiCadIpcClient::new(&mock.url).delete_footprint("R1");
        assert_eq!(*deletes.lock().unwrap(), deletes_expected);
        match (valid_before, valid_after) {
            (true, true) => result.unwrap(),
            (false, _) => {
                let error = result.unwrap_err();
                let refusal = copperpour_ipc::PreflightRefusal::from_error(&error).unwrap();
                assert!(refusal.reason.contains("no delete was sent"), "{error:#}");
            }
            (true, false) => {
                let error = result.unwrap_err();
                let unknown = error
                    .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                    .unwrap();
                assert!(
                    unknown.reason.contains("original-kiid")
                        && unknown.reason.contains("test.kicad_pcb")
                );
            }
        }
    }
}

/// The mock answers no `DeleteItems`: an empty reference is refused before one
/// could pick the unreferenced footprint (#1881).
#[test]
fn an_empty_reference_does_not_delete_an_unreferenced_footprint() {
    let mock = spawn_kicad_holding_items(vec![footprint_with_pads("", vec![])]);
    let error = KiCadIpcClient::new(&mock.url)
        .delete_footprint("")
        .unwrap_err();
    assert_eq!(error.to_string(), "Footprint '' not found");
}

#[test]
fn footprint_delete_preserves_kicads_inventory_rejection_without_sending_delete() {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let observed = commands.clone();
    let mock = spawn_mock(move |request| {
        let command = request.message.unwrap();
        let name = builders::any_type_name(&command);
        observed.lock().unwrap().push(name.to_owned());
        match name {
            "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
            "kiapi.common.commands.GetItems" => {
                Some(unsupported_response(kiapi::common::ApiStatusCode::AsBusy))
            }
            other => panic!("unexpected command {other}"),
        }
    });
    let error = KiCadIpcClient::new(&mock.url)
        .delete_footprint("R1")
        .unwrap_err();
    let status = copperpour_ipc::client::ApiStatusError::from_error(&error).unwrap();
    assert_eq!(status.code, kiapi::common::ApiStatusCode::AsBusy as i32);
    let classified = copperpour_ipc::IpcFailure::from_error(error);
    let copperpour_ipc::IpcFailure::Preflight(refusal) = classified else {
        panic!("expected a preflight refusal, got {classified:?}");
    };
    assert_eq!(refusal.kicad_status.as_deref(), Some("AS_BUSY"));
    assert!(refusal.reason.contains("no delete was sent"), "{refusal:?}");
    assert_eq!(
        *commands.lock().unwrap(),
        [
            "kiapi.common.commands.GetOpenDocuments",
            "kiapi.common.commands.GetItems"
        ]
    );
}

#[test]
fn footprint_delete_checks_the_original_kiid_not_the_reference() {
    use kiapi::common::{commands, types::ItemRequestStatus};
    for (id, reference, absent) in [("original", "R2", false), ("replacement", "R1", true)] {
        let deletes = Arc::new(Mutex::new(0));
        let observed = deletes.clone();
        let mock = spawn_mock(move |request| {
            let command = request.message.unwrap();
            match builders::any_type_name(&command) {
                "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
                "kiapi.common.commands.GetItems" => {
                    let (id, reference) = if *observed.lock().unwrap() == 0 {
                        ("original", "R1")
                    } else {
                        (id, reference)
                    };
                    Some(reply_with(builders::pack_any(
                        &commands::GetItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            items: vec![builders::pack_any(
                                &kicad_footprint(id, reference),
                                "kiapi.board.types.FootprintInstance",
                            )],
                            ..Default::default()
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )))
                }
                "kiapi.common.commands.DeleteItems" => {
                    let delete = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                    assert_eq!(delete.item_ids[0].value, "original");
                    *observed.lock().unwrap() += 1;
                    Some(reply_with(builders::pack_any(
                        &commands::DeleteItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    )))
                }
                other => panic!("unexpected {other}"),
            }
        });
        let result = KiCadIpcClient::new(&mock.url).delete_footprint("R1");
        assert_eq!(*deletes.lock().unwrap(), 1);
        if absent {
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            let unknown = error
                .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                .unwrap();
            assert!(
                unknown.reason.contains("original") && unknown.reason.contains("still present"),
                "{unknown}"
            );
        }
    }
}

/// Deleting by KIID takes that footprint whatever reference it carries, never
/// the one that carries the reference, and sends nothing when it is gone.
#[test]
fn footprint_delete_by_kiid_ignores_who_carries_the_reference() {
    use kiapi::common::{commands, types::ItemRequestStatus};
    for (listed, removed) in [
        (vec![("other", "R1"), ("created", "R2")], Some("created")),
        (vec![("other", "R1"), ("created", "R1")], Some("created")),
        (vec![("other", "R1")], None),
        (vec![], None),
    ] {
        let case = format!("{listed:?}");
        let deleted = Arc::new(Mutex::new(Vec::<String>::new()));
        let observed = deleted.clone();
        let mock = spawn_mock(move |request| {
            let command = request.message.unwrap();
            match builders::any_type_name(&command) {
                "kiapi.common.commands.GetOpenDocuments" => Some(open_board_response()),
                "kiapi.common.commands.GetItems" => {
                    let deleted = observed.lock().unwrap();
                    let items = listed
                        .iter()
                        .filter(|(id, _)| !deleted.iter().any(|gone| gone == id))
                        .map(|(id, reference)| {
                            builders::pack_any(
                                &kicad_footprint(id, reference),
                                "kiapi.board.types.FootprintInstance",
                            )
                        })
                        .collect();
                    Some(reply_with(builders::pack_any(
                        &commands::GetItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            items,
                            ..Default::default()
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )))
                }
                "kiapi.common.commands.DeleteItems" => {
                    let delete = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                    let ids = delete.item_ids.into_iter().map(|id| id.value);
                    observed.lock().unwrap().extend(ids);
                    Some(reply_with(builders::pack_any(
                        &commands::DeleteItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    )))
                }
                other => panic!("unexpected {other}"),
            }
        });
        let result = KiCadIpcClient::new(&mock.url)
            .delete_footprint_by_kiid("R1", "created")
            .unwrap();
        assert_eq!(result, removed.is_some(), "{case}");
        assert_eq!(
            *deleted.lock().unwrap(),
            removed.into_iter().collect::<Vec<_>>(),
            "{case}"
        );
    }
}

#[test]
fn generic_helpers_refuse_unbound_ambiguous_or_unidentifiable_documents() {
    let mut unidentifiable = doc_for("unknown.kicad_pcb");
    unidentifiable.project = None;
    for (documents, expected) in [
        (vec![], "wrong"),
        (
            vec![doc_for("a.kicad_pcb"), doc_for("b.kicad_pcb")],
            "multiple",
        ),
        (vec![unidentifiable], "unresolved"),
    ] {
        let mock = spawn_mock(move |request| {
            let message = request.message.unwrap();
            assert!(
                message.type_url.ends_with("GetOpenDocuments"),
                "must refuse before command"
            );
            Some(reply_with(builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: documents.clone(),
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )))
        });
        let client = KiCadIpcClient::new(&mock.url);
        let failure = copperpour_ipc::IpcFailure::from_error(
            client.create_items(vec![any_item()]).unwrap_err(),
        );
        match (expected, failure) {
            (
                "wrong",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::NoOpenDocuments { .. },
                    ..
                },
            )
            | (
                "multiple",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::AmbiguousDocument { .. },
                    ..
                },
            )
            | (
                "unresolved",
                copperpour_ipc::IpcFailure::Target {
                    error: copperpour_ipc::BoardTargetError::UnresolvedDocumentIdentities { .. },
                    ..
                },
            ) => {}
            (_, other) => panic!("unexpected classification: {other:?}"),
        }
    }
}

#[test]
fn repeating_lookup_cannot_replace_the_bound_typed_document() {
    let observations = std::sync::atomic::AtomicUsize::new(0);
    let mock = spawn_mock(move |request| {
        assert!(
            request
                .message
                .unwrap()
                .type_url
                .ends_with("GetOpenDocuments")
        );
        let mut doc = doc_for("target.kicad_pcb");
        if observations.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            doc.project.as_mut().unwrap().name = "replacement".into();
        }
        Some(reply_with(builders::pack_any(
            &kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![doc],
            },
            "kiapi.common.commands.GetOpenDocumentsResponse",
        )))
    });
    let client = KiCadIpcClient::new(&mock.url);
    client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .unwrap();
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .find_open_board(&mock_board("target.kicad_pcb"))
            .unwrap_err(),
    );
    assert!(matches!(
        failure,
        copperpour_ipc::IpcFailure::Target {
            error: copperpour_ipc::BoardTargetError::StaleDocument { .. },
            ..
        }
    ));
}

#[test]
fn generic_reobservation_cannot_replace_the_bound_typed_document() {
    let observations = std::sync::atomic::AtomicUsize::new(0);
    let mock = spawn_mock(move |request| {
        let message = request.message.unwrap();
        if message.type_url.ends_with("GetItems") {
            return Some(reply_with(builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![],
                },
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        assert!(message.type_url.ends_with("GetOpenDocuments"));
        let mut doc = doc_for("target.kicad_pcb");
        if observations.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            doc.project.as_mut().unwrap().name = "replacement".into();
        }
        Some(reply_with(builders::pack_any(
            &kiapi::common::commands::GetOpenDocumentsResponse {
                documents: vec![doc],
            },
            "kiapi.common.commands.GetOpenDocumentsResponse",
        )))
    });
    let client = KiCadIpcClient::new(&mock.url);
    client
        .find_open_board(&mock_board("target.kicad_pcb"))
        .unwrap();
    let failure = copperpour_ipc::IpcFailure::from_error(
        client
            .get_items(kiapi::common::types::KiCadObjectType::KotPcbFootprint)
            .unwrap_err(),
    );
    assert!(matches!(
        failure,
        copperpour_ipc::IpcFailure::Target {
            error: copperpour_ipc::BoardTargetError::StaleDocument { .. },
            ..
        }
    ));
}

fn navigation_project_path() -> &'static str {
    if cfg!(windows) {
        r"C:\design"
    } else {
        "/design"
    }
}

fn navigation_project() -> kiapi::common::types::ProjectSpecifier {
    kiapi::common::types::ProjectSpecifier {
        name: "navigation".to_string(),
        path: navigation_project_path().to_string(),
    }
}

fn navigation_board_document() -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                "navigation.kicad_pcb".to_string(),
            ),
        ),
        project: Some(navigation_project()),
    }
}

fn navigation_sheet_document(ids: &[&str]) -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypeSchematic as i32,
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::SheetPath(
                kiapi::common::types::SheetPath {
                    path: ids.iter().map(|id| kiid(id)).collect(),
                    path_human_readable: "/child".to_string(),
                },
            ),
        ),
        project: Some(navigation_project()),
    }
}

fn open_navigation_documents_response(
    documents: Vec<kiapi::common::types::DocumentSpecifier>,
) -> kiapi::common::ApiResponse {
    reply_with(builders::pack_any(
        &kiapi::common::commands::GetOpenDocumentsResponse { documents },
        "kiapi.common.commands.GetOpenDocumentsResponse",
    ))
}

fn selection_response(items: Vec<prost_types::Any>) -> kiapi::common::ApiResponse {
    reply_with(builders::pack_any(
        &kiapi::common::commands::SelectionResponse { items },
        "kiapi.common.commands.SelectionResponse",
    ))
}

fn navigation_project_identity() -> Option<IpcProjectIdentity> {
    Some(IpcProjectIdentity {
        name: "navigation".to_string(),
        path: navigation_project_path().to_string(),
    })
}

fn navigation_board_target() -> IpcEditorDocument {
    let document_path = std::path::Path::new(navigation_project_path())
        .join("navigation.kicad_pcb")
        .display()
        .to_string();
    IpcEditorDocument {
        editor: IpcEditorKind::Pcb,
        project: navigation_project_identity(),
        document_path: Some(document_path),
        sheet_instance_path: None,
    }
}

fn navigation_sheet_target(ids: &[&str]) -> IpcEditorDocument {
    IpcEditorDocument {
        editor: IpcEditorKind::Schematic,
        project: navigation_project_identity(),
        document_path: None,
        sheet_instance_path: Some(IpcSheetInstancePath {
            kiids: ids.iter().map(|id| (*id).to_string()).collect(),
            human_readable: "/child".to_string(),
        }),
    }
}

fn selection_kind(error: &anyhow::Error) -> IpcSelectionObservationErrorKind {
    IpcSelectionObservationError::from_error(error)
        .expect("typed selection observation error")
        .kind
}

#[test]
fn selection_observation_is_bound_to_the_exact_board_and_returns_stable_kiids() {
    let captured = Arc::new(Mutex::new(None));
    let captured_in_mock = captured.clone();
    let footprint = kiapi::board::types::FootprintInstance {
        id: Some(kiid("footprint-kiid")),
        ..Default::default()
    };
    let selected = builders::pack_any(&footprint, "kiapi.board.types.FootprintInstance");
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_navigation_documents_response(vec![
                navigation_board_document(),
            ]));
        }
        if message.type_url.ends_with("GetSelection") {
            let request = kiapi::common::commands::GetSelection::decode(message.value.as_slice())
                .expect("selection request");
            record_doc(&captured_in_mock, &request.header);
            return Some(selection_response(vec![selected.clone()]));
        }
        panic!("unexpected request {}", message.type_url);
    });

    let observation = KiCadIpcClient::new(&mock.url)
        .observe_selection(&navigation_board_target())
        .expect("selection observation");
    assert_eq!(observation.editor, IpcEditorKind::Pcb);
    assert_eq!(observation.project, navigation_project_identity());
    assert_eq!(observation.selected_objects.len(), 1);
    assert_eq!(observation.selected_objects[0].kiid, "footprint-kiid");
    assert_eq!(observation.selected_objects[0].object_type, "pcb_footprint");
    assert_eq!(
        captured.lock().unwrap().as_deref(),
        Some("navigation.kicad_pcb")
    );
}

/// A schematic editor on the child sheet with only `item` selected.
fn spawn_schematic_selection_mock(item: prost_types::Any) -> MockKicad {
    spawn_mock(move |request| {
        let message = request.message.expect("command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_navigation_documents_response(vec![
                navigation_sheet_document(&["root", "child"]),
            ]));
        }
        if message.type_url.ends_with("GetSelection") {
            return Some(selection_response(vec![item.clone()]));
        }
        panic!("unexpected request {}", message.type_url);
    })
}

#[test]
fn schematic_selection_preserves_the_exact_sheet_instance_and_label_kiid() {
    let label = kiapi::schematic::types::LocalLabel {
        id: Some(kiid("label-kiid")),
        ..Default::default()
    };
    let mock = spawn_schematic_selection_mock(builders::pack_any(
        &label,
        "kiapi.schematic.types.LocalLabel",
    ));
    let target = navigation_sheet_target(&["root", "child"]);
    let observation = KiCadIpcClient::new(&mock.url)
        .observe_selection(&target)
        .expect("schematic selection is valid");
    assert_eq!(observation.selected_objects[0].kiid, "label-kiid");
    assert_eq!(
        observation.selected_objects[0].object_type,
        "schematic_label"
    );
    assert_eq!(observation.sheet_instance_path, target.sheet_instance_path);
}

fn observe_selected_schematic_item(
    item: prost_types::Any,
) -> anyhow::Result<copperpour_ipc::IpcSelectedObject> {
    let mock = spawn_schematic_selection_mock(item);
    let mut observation = KiCadIpcClient::new(&mock.url)
        .observe_selection(&navigation_sheet_target(&["root", "child"]))?;
    assert_eq!(observation.selected_objects.len(), 1);
    Ok(observation.selected_objects.remove(0))
}

#[test]
fn schematic_selection_decodes_every_kicad_11_item_with_a_kiid() {
    use kiapi::schematic::types;

    macro_rules! case {
        ($message:ident, $object_type:literal) => {
            (
                $object_type,
                builders::pack_any(
                    &types::$message {
                        id: Some(kiid($object_type)),
                        ..Default::default()
                    },
                    concat!("kiapi.schematic.types.", stringify!($message)),
                ),
            )
        };
    }
    let cell = types::SchematicTableCell {
        text_box: Some(types::SchematicTextBox {
            id: Some(kiid("schematic_table_cell")),
            ..Default::default()
        }),
        ..Default::default()
    };
    // Each item's KIID is its expected object type.
    let cases = [
        case!(SchematicLine, "schematic_line"),
        case!(SchematicSymbolInstance, "schematic_symbol"),
        case!(SchematicPin, "schematic_pin"),
        case!(SheetSymbol, "schematic_sheet"),
        case!(SheetPin, "schematic_sheet_pin"),
        case!(Junction, "schematic_junction"),
        case!(NoConnectMarker, "schematic_no_connect"),
        case!(BusEntry, "schematic_bus_entry"),
        case!(SchematicText, "schematic_text"),
        case!(SchematicTextBox, "schematic_text_box"),
        case!(SchematicTable, "schematic_table"),
        case!(SchematicGraphicShape, "schematic_shape"),
        case!(SchematicImage, "schematic_image"),
        case!(SchematicRuleArea, "schematic_rule_area"),
        case!(Group, "schematic_group"),
        (
            "schematic_table_cell",
            builders::pack_any(&cell, "kiapi.schematic.types.SchematicTableCell"),
        ),
    ];
    for (object_type, item) in cases {
        let protocol_type = builders::any_type_name(&item).to_string();
        let object = observe_selected_schematic_item(item.clone())
            .unwrap_or_else(|error| panic!("{protocol_type}: {error:#}"));
        assert_eq!(object.kiid, object_type, "{protocol_type}");
        assert_eq!(object.object_type, object_type, "{protocol_type}");
        assert_eq!(object.protocol_type, protocol_type);

        let error = observe_selected_schematic_item(prost_types::Any {
            value: Vec::new(),
            ..item
        })
        .expect_err("an item without a KIID must fail closed");
        assert_eq!(
            selection_kind(&error),
            IpcSelectionObservationErrorKind::MalformedSelectedObject,
            "{protocol_type}: {error:#}"
        );
    }
}

#[test]
fn a_selected_schematic_field_is_unsupported_because_kicad_sends_no_kiid() {
    let error = observe_selected_schematic_item(builders::pack_any(
        &kiapi::schematic::types::SchematicField {
            name: "Reference".to_string(),
            ..Default::default()
        },
        "kiapi.schematic.types.SchematicField",
    ))
    .expect_err("a field cannot be identified");
    assert_eq!(
        selection_kind(&error),
        IpcSelectionObservationErrorKind::UnsupportedObjectType,
        "{error:#}"
    );
}

#[test]
fn selection_refuses_wrong_project_document_and_sheet_without_retargeting() {
    let cases = [
        (
            navigation_board_target(),
            vec![kiapi::common::types::DocumentSpecifier {
                project: Some(kiapi::common::types::ProjectSpecifier {
                    name: "other".to_string(),
                    path: r"C:\other".to_string(),
                }),
                ..navigation_board_document()
            }],
            IpcSelectionObservationErrorKind::WrongProject,
        ),
        (
            navigation_board_target(),
            vec![kiapi::common::types::DocumentSpecifier {
                identifier: Some(
                    kiapi::common::types::document_specifier::Identifier::BoardFilename(
                        "other.kicad_pcb".to_string(),
                    ),
                ),
                ..navigation_board_document()
            }],
            IpcSelectionObservationErrorKind::WrongDocument,
        ),
        (
            navigation_sheet_target(&["root", "requested"]),
            vec![navigation_sheet_document(&["root", "other"])],
            IpcSelectionObservationErrorKind::WrongSheetInstance,
        ),
    ];
    for (target, documents, expected) in cases {
        let mock = spawn_mock(move |request| {
            let message = request.message.expect("command");
            assert!(message.type_url.ends_with("GetOpenDocuments"));
            Some(open_navigation_documents_response(documents.clone()))
        });
        let error = KiCadIpcClient::new(&mock.url)
            .observe_selection(&target)
            .expect_err("target mismatch must fail closed");
        assert_eq!(selection_kind(&error), expected, "{error:#}");
    }
}

#[test]
fn duplicate_document_identity_is_ambiguous_not_first_match() {
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("command");
        assert!(message.type_url.ends_with("GetOpenDocuments"));
        Some(open_navigation_documents_response(vec![
            navigation_board_document(),
            navigation_board_document(),
        ]))
    });
    let error = KiCadIpcClient::new(&mock.url)
        .observe_selection(&navigation_board_target())
        .expect_err("duplicates must be ambiguous");
    assert_eq!(
        selection_kind(&error),
        IpcSelectionObservationErrorKind::AmbiguousDocument
    );
}

#[test]
fn malformed_or_unsupported_selected_objects_fail_the_whole_observation() {
    let items = [
        builders::pack_any(
            &kiapi::board::types::FootprintInstance::default(),
            "kiapi.board.types.FootprintInstance",
        ),
        prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.NoSuchItem".to_string(),
            value: Vec::new(),
        },
    ];
    let expected = [
        IpcSelectionObservationErrorKind::MalformedSelectedObject,
        IpcSelectionObservationErrorKind::UnsupportedObjectType,
    ];
    for (item, expected) in items.into_iter().zip(expected) {
        let mock = spawn_mock(move |request| {
            let message = request.message.expect("command");
            if message.type_url.ends_with("GetOpenDocuments") {
                return Some(open_navigation_documents_response(vec![
                    navigation_board_document(),
                ]));
            }
            Some(selection_response(vec![item.clone()]))
        });
        let error = KiCadIpcClient::new(&mock.url)
            .observe_selection(&navigation_board_target())
            .expect_err("unverifiable selected object must fail closed");
        assert_eq!(selection_kind(&error), expected, "{error:#}");
    }
}

/// A barcode, reference image, reference point, table or table cell used to fail
/// the whole selection (#1914).
#[test]
fn board_selection_decodes_barcodes_images_points_tables_and_table_cells() {
    use kiapi::board::types;

    macro_rules! case {
        ($message:ident, $object_type:literal) => {
            (
                $object_type,
                builders::pack_any(
                    &types::$message {
                        id: Some(kiid($object_type)),
                        ..Default::default()
                    },
                    concat!("kiapi.board.types.", stringify!($message)),
                ),
            )
        };
    }
    let cell = types::TableCell {
        text_box: Some(types::BoardTextBox {
            id: Some(kiid("pcb_table_cell")),
            ..Default::default()
        }),
        ..Default::default()
    };
    // Each item's KIID is its expected object type.
    let cases = [
        case!(FootprintInstance, "pcb_footprint"),
        case!(Barcode, "pcb_barcode"),
        case!(ReferenceImage, "pcb_reference_image"),
        case!(ReferencePoint, "pcb_reference_point"),
        case!(Table, "pcb_table"),
        (
            "pcb_table_cell",
            builders::pack_any(&cell, "kiapi.board.types.TableCell"),
        ),
    ];
    let observe = |items: Vec<prost_types::Any>| {
        let mock = spawn_mock(move |request| {
            let message = request.message.expect("command");
            if message.type_url.ends_with("GetOpenDocuments") {
                return Some(open_navigation_documents_response(vec![
                    navigation_board_document(),
                ]));
            }
            Some(selection_response(items.clone()))
        });
        KiCadIpcClient::new(&mock.url).observe_selection(&navigation_board_target())
    };

    let items = cases.iter().map(|(_, item)| item.clone()).collect();
    let selected = observe(items)
        .expect("a mixed selection is read")
        .selected_objects;
    assert_eq!(selected.len(), cases.len());
    for (object, (object_type, item)) in selected.iter().zip(&cases) {
        assert_eq!(object.kiid, *object_type);
        assert_eq!(object.object_type, *object_type);
        assert_eq!(object.protocol_type, builders::any_type_name(item));
    }

    for (object_type, item) in cases {
        let error = observe(vec![prost_types::Any {
            value: Vec::new(),
            ..item
        }])
        .expect_err("an item without a KIID must fail closed");
        assert_eq!(
            selection_kind(&error),
            IpcSelectionObservationErrorKind::MalformedSelectedObject,
            "{object_type}: {error:#}"
        );
    }
}

#[test]
fn document_disappearing_during_selection_readback_is_stale_editor_state() {
    let open_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reads_in_mock = open_reads.clone();
    let mock = spawn_mock(move |request| {
        let message = request.message.expect("command");
        if message.type_url.ends_with("GetOpenDocuments") {
            let read = reads_in_mock.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let documents = if read == 0 {
                vec![navigation_board_document()]
            } else {
                Vec::new()
            };
            return Some(open_navigation_documents_response(documents));
        }
        Some(selection_response(Vec::new()))
    });
    let error = KiCadIpcClient::new(&mock.url)
        .observe_selection(&navigation_board_target())
        .expect_err("disappeared document is stale state");
    assert_eq!(
        selection_kind(&error),
        IpcSelectionObservationErrorKind::StaleEditorState
    );
}

fn selected_footprints(ids: &std::collections::BTreeSet<String>) -> Vec<prost_types::Any> {
    ids.iter()
        .map(|id| {
            builders::pack_any(
                &kiapi::board::types::FootprintInstance {
                    id: Some(kiid(id)),
                    ..Default::default()
                },
                "kiapi.board.types.FootprintInstance",
            )
        })
        .collect()
}

fn spawn_selection_mutation_mock(initial: &[&str], apply_mutation: bool) -> MockKicad {
    let selection = Arc::new(Mutex::new(
        initial
            .iter()
            .map(|id| (*id).to_string())
            .collect::<std::collections::BTreeSet<_>>(),
    ));
    let selection_in_mock = selection.clone();
    spawn_mock(move |request| {
        let message = request.message.expect("command");
        if message.type_url.ends_with("GetOpenDocuments") {
            return Some(open_navigation_documents_response(vec![
                navigation_board_document(),
            ]));
        }
        if message.type_url.ends_with("GetSelection") {
            return Some(selection_response(selected_footprints(
                &selection_in_mock.lock().unwrap(),
            )));
        }

        let mutation_header = if message.type_url.ends_with("ClearSelection") {
            let command =
                kiapi::common::commands::ClearSelection::decode(message.value.as_slice()).unwrap();
            if apply_mutation {
                selection_in_mock.lock().unwrap().clear();
            }
            command.header
        } else if message.type_url.ends_with("AddToSelection") {
            let command =
                kiapi::common::commands::AddToSelection::decode(message.value.as_slice()).unwrap();
            if apply_mutation {
                selection_in_mock
                    .lock()
                    .unwrap()
                    .extend(command.items.iter().map(|id| id.value.clone()));
            }
            command.header
        } else if message.type_url.ends_with("RemoveFromSelection") {
            let command =
                kiapi::common::commands::RemoveFromSelection::decode(message.value.as_slice())
                    .unwrap();
            if apply_mutation {
                let mut selection = selection_in_mock.lock().unwrap();
                for id in &command.items {
                    selection.remove(&id.value);
                }
            }
            command.header
        } else {
            panic!("unexpected request {}", message.type_url);
        };
        let document = mutation_header
            .as_ref()
            .and_then(|header| header.document.as_ref())
            .expect("selection mutation document");
        assert_eq!(board_filename(document), "navigation.kicad_pcb");
        Some(selection_response(selected_footprints(
            &selection_in_mock.lock().unwrap(),
        )))
    })
}

#[test]
fn clear_add_and_remove_selection_are_proven_by_exact_readback() {
    let cases = [
        (IpcSelectionMutation::Clear, vec!["a"], Vec::<String>::new()),
        (
            IpcSelectionMutation::Add,
            vec!["a"],
            vec!["a".to_string(), "b".to_string()],
        ),
        (
            IpcSelectionMutation::Remove,
            vec!["a", "b"],
            vec!["a".to_string()],
        ),
    ];
    for (operation, initial, expected) in cases {
        let mock = spawn_selection_mutation_mock(&initial, true);
        let requested = match operation {
            IpcSelectionMutation::Clear => Vec::new(),
            IpcSelectionMutation::Add | IpcSelectionMutation::Remove => vec!["b".to_string()],
        };
        let result = KiCadIpcClient::new(&mock.url)
            .mutate_selection(&navigation_board_target(), operation, &requested)
            .expect("verified selection mutation");
        let mut observed = result
            .after
            .selected_objects
            .iter()
            .map(|object| object.kiid.clone())
            .collect::<Vec<_>>();
        observed.sort();
        assert_eq!(observed, expected);
        assert_eq!(result.operation, operation);
        assert!(result.evidence_source.contains("get_selection_readback"));
    }
}

#[test]
fn transport_success_without_the_requested_selection_change_is_a_mismatch() {
    let mock = spawn_selection_mutation_mock(&["a"], false);
    let error = KiCadIpcClient::new(&mock.url)
        .mutate_selection(
            &navigation_board_target(),
            IpcSelectionMutation::Add,
            &["b".to_string()],
        )
        .expect_err("unchanged readback is not success");
    let typed = IpcSelectionMutationError::from_error(&error).expect("typed mutation error");
    assert_eq!(typed.kind, IpcSelectionMutationErrorKind::ReadbackMismatch);
    assert_eq!(typed.before_kiids, ["a"]);
    assert_eq!(typed.after_kiids, ["a"]);
}

/// A selected item of a type no decoder arm knows.
fn undecodable_item() -> prost_types::Any {
    prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.NotAKnownItem".to_string(),
        value: Vec::new(),
    }
}

/// Answers the first `GetSelection` with `before` and later ones with `after`,
/// and each selection change with `change`. The second value lists the
/// selection changes KiCad received.
fn spawn_scripted_selection_mock(
    before: kiapi::common::ApiResponse,
    change: kiapi::common::ApiResponse,
    after: kiapi::common::ApiResponse,
) -> (MockKicad, Arc<Mutex<Vec<String>>>) {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let sent = changes.clone();
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let mock = spawn_mock(move |request| {
        let command = request.message.expect("command").type_url;
        if command.ends_with("GetOpenDocuments") {
            return Some(open_navigation_documents_response(vec![
                navigation_board_document(),
            ]));
        }
        if command.ends_with("GetSelection") {
            let read = reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Some(if read == 0 {
                before.clone()
            } else {
                after.clone()
            });
        }
        let name = command.rsplit('.').next().unwrap().to_string();
        sent.lock().unwrap().push(name);
        Some(change.clone())
    });
    (mock, changes)
}

fn refused_response(code: kiapi::common::ApiStatusCode) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: code as i32,
            error_message: "refused by the mock".to_string(),
        }),
        ..Default::default()
    }
}

#[test]
fn a_selection_change_that_cannot_be_read_back_has_an_uncertain_outcome() {
    let empty = || selection_response(Vec::new());
    let unreadable = || selection_response(vec![undecodable_item()]);
    let add = || (IpcSelectionMutation::Add, vec!["b".to_string()]);
    let cases = [
        (add(), empty(), unreadable(), "NotAKnownItem"),
        (
            add(),
            empty(),
            refused_response(kiapi::common::ApiStatusCode::AsBusy),
            "refused by the mock",
        ),
        (
            (IpcSelectionMutation::Clear, Vec::new()),
            empty(),
            unreadable(),
            "NotAKnownItem",
        ),
        // The answer to the change itself was lost, then had no payload.
        (
            add(),
            kiapi::common::ApiResponse::default(),
            empty(),
            "AddToSelection",
        ),
        (
            add(),
            kiapi::common::ApiResponse {
                message: None,
                ..empty()
            },
            empty(),
            "no selection mutation response payload",
        ),
    ];
    for ((operation, requested), change, after, cause) in cases {
        let (mock, changes) = spawn_scripted_selection_mock(empty(), change, after);
        let error = KiCadIpcClient::new(&mock.url)
            .mutate_selection(&navigation_board_target(), operation, &requested)
            .expect_err("an unproven change is not success");
        let typed = IpcSelectionMutationError::from_error(&error)
            .unwrap_or_else(|| panic!("untyped error for {cause}: {error:#}"));
        assert_eq!(typed.kind, IpcSelectionMutationErrorKind::OutcomeUncertain);
        assert_eq!(typed.operation, operation);
        assert_eq!(typed.requested_kiids, requested);
        assert!(typed.reason.contains(cause), "{cause}: {}", typed.reason);
        assert_eq!(changes.lock().unwrap().len(), 1, "{cause}");
    }
}

#[test]
fn a_selection_change_kicad_refuses_is_not_an_uncertain_outcome() {
    let (mock, _) = spawn_scripted_selection_mock(
        selection_response(Vec::new()),
        refused_response(kiapi::common::ApiStatusCode::AsBadRequest),
        selection_response(Vec::new()),
    );
    let error = KiCadIpcClient::new(&mock.url)
        .mutate_selection(
            &navigation_board_target(),
            IpcSelectionMutation::Add,
            &["b".to_string()],
        )
        .expect_err("refused change");
    assert!(IpcSelectionMutationError::from_error(&error).is_none());
    assert!(copperpour_ipc::ApiStatusError::from_error(&error).is_some());
}

#[test]
fn clear_empties_a_selection_that_cannot_be_decoded() {
    let without_kiid = builders::pack_any(
        &kiapi::board::types::FootprintInstance::default(),
        "kiapi.board.types.FootprintInstance",
    );
    for item in [undecodable_item(), without_kiid] {
        let (mock, changes) = spawn_scripted_selection_mock(
            selection_response(vec![item]),
            selection_response(Vec::new()),
            selection_response(Vec::new()),
        );
        let result = KiCadIpcClient::new(&mock.url)
            .mutate_selection(&navigation_board_target(), IpcSelectionMutation::Clear, &[])
            .expect("an empty readback proves the clear");
        assert_eq!(result.before, None);
        assert!(result.after.selected_objects.is_empty());
        assert_eq!(*changes.lock().unwrap(), ["ClearSelection"]);
    }
}

#[test]
fn a_clear_that_leaves_objects_says_the_earlier_selection_was_unreadable() {
    let left = selected_footprints(&["a".to_string()].into());
    let (mock, _) = spawn_scripted_selection_mock(
        selection_response(vec![undecodable_item()]),
        selection_response(Vec::new()),
        selection_response(left),
    );
    let error = KiCadIpcClient::new(&mock.url)
        .mutate_selection(&navigation_board_target(), IpcSelectionMutation::Clear, &[])
        .expect_err("an object is still selected");
    let typed = IpcSelectionMutationError::from_error(&error).expect("typed mutation error");
    assert_eq!(typed.kind, IpcSelectionMutationErrorKind::ReadbackMismatch);
    assert_eq!(typed.after_kiids, ["a"]);
    assert!(typed.reason.contains("could not be read"), "{typed}");
}

#[test]
fn an_unreadable_selection_still_refuses_what_depends_on_it() {
    let unreadable = selection_response(vec![undecodable_item()]);
    let refused = refused_response(kiapi::common::ApiStatusCode::AsBusy);
    for (operation, requested, before) in [
        (
            IpcSelectionMutation::Add,
            vec!["b".to_string()],
            unreadable.clone(),
        ),
        (
            IpcSelectionMutation::Remove,
            vec!["b".to_string()],
            unreadable,
        ),
        // KiCad did not answer the read, which says nothing about its items.
        (IpcSelectionMutation::Clear, Vec::new(), refused),
    ] {
        let (mock, changes) = spawn_scripted_selection_mock(
            before,
            selection_response(Vec::new()),
            selection_response(Vec::new()),
        );
        let error = KiCadIpcClient::new(&mock.url)
            .mutate_selection(&navigation_board_target(), operation, &requested)
            .expect_err("refused before the change");
        assert!(IpcSelectionMutationError::from_error(&error).is_none());
        assert!(changes.lock().unwrap().is_empty(), "{operation:?} was sent");
    }
}

#[test]
fn invalid_selection_mutations_are_rejected_before_transport() {
    let client = KiCadIpcClient::new("inproc://not-contacted");
    for (operation, requested) in [
        (IpcSelectionMutation::Clear, vec!["a".to_string()]),
        (IpcSelectionMutation::Add, Vec::new()),
        (
            IpcSelectionMutation::Remove,
            vec!["a".to_string(), "a".to_string()],
        ),
    ] {
        let error = client
            .mutate_selection(&navigation_board_target(), operation, &requested)
            .expect_err("invalid request");
        assert_eq!(
            IpcSelectionMutationError::from_error(&error)
                .expect("typed mutation error")
                .kind,
            IpcSelectionMutationErrorKind::InvalidRequest
        );
    }
}

/// The per-layer name lookups are cosmetic, and each one is a whole round trip.
/// A KiCad that answers the enabled set and then slows to a crawl must not hold
/// the read for a quarter of an hour, so the loop stops when its budget is
/// spent and the canonical names stand. The budget bounds the waiting, not just
/// the starting: a lookup begun just under the deadline waits only what is left
/// of the budget, never the client's default receive timeout.
mod layer_name_budget {
    use super::*;

    /// Counts the name lookups, so a test can prove the loop stopped rather
    /// than inferring it from the absence of names.
    fn spawn_kicad_naming_layers(asked: Arc<Mutex<usize>>) -> SlowKicad {
        spawn_kicad_naming_layers_after(asked, Duration::ZERO)
    }

    /// A mock whose slow answers are cut short when the test ends. Fields drop
    /// in order: closing `_release` wakes a responder still waiting out its
    /// delay, so dropping `server` joins the worker at once.
    struct SlowKicad {
        _release: std::sync::mpsc::Sender<()>,
        server: MockKicad,
    }

    impl std::ops::Deref for SlowKicad {
        type Target = MockKicad;

        fn deref(&self) -> &MockKicad {
            &self.server
        }
    }

    /// The same, with KiCad taking `delay` to answer each name lookup — a
    /// KiCad that has slowed to a crawl without dying.
    fn spawn_kicad_naming_layers_after(asked: Arc<Mutex<usize>>, delay: Duration) -> SlowKicad {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let server = spawn_mock(move |request| {
            let command = request.message.expect("a command");
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                return Some(reply_with(builders::pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        layers: vec![
                            kiapi::board::types::BoardLayer::BlFCu as i32,
                            kiapi::board::types::BoardLayer::BlBCu as i32,
                        ],
                        copper_layer_count: 2,
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                )));
            }
            if command.type_url.ends_with("GetBoardLayerName") {
                *asked.lock().unwrap() += 1;
                let _ = released.recv_timeout(delay);
                return Some(reply_with(builders::pack_any(
                    &kiapi::board::commands::BoardLayerNameResponse {
                        name: "renamed in the editor".to_string(),
                    },
                    "kiapi.board.commands.BoardLayerNameResponse",
                )));
            }
            Some(ok_response())
        });
        SlowKicad {
            _release: release,
            server,
        }
    }

    #[test]
    fn a_spent_budget_stops_the_lookups_and_keeps_the_enabled_set() {
        let asked = Arc::new(Mutex::new(0));
        let server = spawn_kicad_naming_layers(asked.clone());
        let client = KiCadIpcClient::new(&server.url);

        let enabled = client
            .get_enabled_layers_named_within(doc_for("test.kicad_pcb"), Duration::ZERO)
            .expect("the enabled set is KiCad's answer, not a casualty of the budget");

        assert_eq!(*asked.lock().unwrap(), 0, "no name was worth asking for");
        assert_eq!(enabled.copper_layer_count, 2);
        let names: Vec<_> = enabled.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["F.Cu", "B.Cu"]);
        assert!(
            enabled.layers.iter().all(|l| l.display_name.is_none()),
            "the canonical name stands in when the budget is spent"
        );
    }

    #[test]
    fn a_budget_with_room_resolves_every_name() {
        let asked = Arc::new(Mutex::new(0));
        let server = spawn_kicad_naming_layers(asked.clone());
        let client = KiCadIpcClient::new(&server.url);

        let enabled = client
            .get_enabled_layers_named_within(doc_for("test.kicad_pcb"), Duration::from_secs(30))
            .expect("KiCad answered everything");

        assert_eq!(*asked.lock().unwrap(), 2);
        assert!(
            enabled
                .layers
                .iter()
                .all(|l| l.display_name.as_deref() == Some("renamed in the editor"))
        );
    }

    /// The bound the budget advertises is wall clock, so the test measures
    /// wall clock. KiCad here answers the enabled set at once and then takes
    /// far longer than the budget over the first name. Waiting for that reply
    /// is the overrun: the client's own receive timeout is 30 s, so a lookup
    /// that falls back on it blows a sub-second budget by two orders of
    /// magnitude while still "stopping" at the deadline afterwards.
    #[test]
    fn a_lookup_started_under_the_deadline_still_stops_at_it() {
        const BUDGET: Duration = Duration::from_millis(400);
        // Long enough that a reply cannot be what ends the wait, and far below
        // the 30 s the lookup would otherwise settle for.
        const KICAD_TAKES: Duration = Duration::from_secs(8);

        let asked = Arc::new(Mutex::new(0));
        let server = spawn_kicad_naming_layers_after(asked.clone(), KICAD_TAKES);
        let client = KiCadIpcClient::new(&server.url);

        let started = std::time::Instant::now();
        let enabled = client
            .get_enabled_layers_named_within(doc_for("test.kicad_pcb"), BUDGET)
            .expect("a slow name lookup is not a failed live read");
        let elapsed = started.elapsed();

        // Generous against a loaded CI runner, and still nowhere near either
        // KiCad's reply or the default receive timeout.
        assert!(
            elapsed < Duration::from_secs(4),
            "the naming loop waited {elapsed:?}, past its {BUDGET:?} budget"
        );
        assert!(
            elapsed < KICAD_TAKES,
            "the loop waited for KiCad's reply ({elapsed:?}) instead of giving up at its budget"
        );
        assert_eq!(
            *asked.lock().unwrap(),
            1,
            "the first lookup started inside the budget; the second must not have"
        );
        assert_eq!(enabled.copper_layer_count, 2);
        let names: Vec<_> = enabled.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["F.Cu", "B.Cu"], "the enabled set is still KiCad's");
        assert!(
            enabled.layers.iter().all(|l| l.display_name.is_none()),
            "a name KiCad never delivered is not a name"
        );
    }

    /// The remaining budget, not a fresh copy of it, bounds each lookup. KiCad
    /// here answers each name in well under the budget, so nothing is slow
    /// enough to stop on its own; what stops the second lookup is that the
    /// first already spent most of what there was. A budget renewed per call
    /// would name both layers.
    #[test]
    fn the_budget_is_spent_across_the_lookups_not_renewed_by_each() {
        // Leave a wide gap between the budget left after the first lookup
        // (<= 300 ms) and the second answer (1000 ms) so loaded CI runners
        // cannot let the second reply beat the remaining timeout, while still
        // keeping each individual reply comfortably under BUDGET so a budget
        // renewed per call would name both layers.
        const KICAD_TAKES: Duration = Duration::from_millis(1_000);
        const BUDGET: Duration = Duration::from_millis(1_300);

        let asked = Arc::new(Mutex::new(0));
        let server = spawn_kicad_naming_layers_after(asked.clone(), KICAD_TAKES);
        let client = KiCadIpcClient::new(&server.url);

        let started = std::time::Instant::now();
        let enabled = client
            .get_enabled_layers_named_within(doc_for("test.kicad_pcb"), BUDGET)
            .expect("a budget spent mid-loop is not a failed live read");
        let elapsed = started.elapsed();

        assert_eq!(
            enabled.layers.len(),
            2,
            "the enabled set is KiCad's, whatever the budget bought"
        );
        assert!(
            enabled.layers[1].display_name.is_none(),
            "the first lookup left under {KICAD_TAKES:?} of the budget, so the second could \
             not have been answered"
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "the loop took {elapsed:?}: the second lookup waited past the budget"
        );
    }
}

/// `get_board_stackup_in` (#716): one `GetBoardStackup` naming the document
/// it was given, and a refusal for an answer it cannot read rather than an
/// empty stackup.
mod board_stackup {
    use super::*;

    fn stackup_response() -> prost_types::Any {
        builders::pack_any(
            &kiapi::board::commands::BoardStackupResponse {
                stackup: Some(kiapi::board::BoardStackup {
                    finish: Some(kiapi::board::BoardFinish {
                        type_name: "None".to_string(),
                    }),
                    layers: vec![kiapi::board::BoardStackupLayer {
                        thickness: Some(kiapi::common::types::Distance { value_nm: 35_000 }),
                        layer: kiapi::board::types::BoardLayer::BlFCu as i32,
                        enabled: true,
                        r#type: kiapi::board::BoardStackupLayerType::BsltCopper as i32,
                        material_name: "copper".to_string(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
            },
            "kiapi.board.commands.BoardStackupResponse",
        )
    }

    #[test]
    fn the_request_names_the_document_and_the_answer_is_decoded() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let server = spawn_mock(move |request| {
            let command = request.message.expect("a command");
            if command.type_url.ends_with("GetBoardStackup") {
                let get = kiapi::board::commands::GetBoardStackup::decode(command.value.as_slice())
                    .unwrap();
                seen.lock().unwrap().push(get.board);
                return Some(reply_with(stackup_response()));
            }
            Some(ok_response())
        });
        let client = KiCadIpcClient::new(&server.url);

        let stackup = client
            .get_board_stackup_in(doc_for("stack.kicad_pcb"))
            .expect("KiCad answered");

        assert_eq!(*asked.lock().unwrap(), [Some(doc_for("stack.kicad_pcb"))]);
        assert_eq!(stackup.finish, "None");
        assert_eq!(stackup.layers.len(), 1);
        assert_eq!(stackup.layers[0].layer.as_deref(), Some("F.Cu"));
        assert_eq!(stackup.layers[0].thickness_nm, 35_000);
    }

    /// KiCad 10.0.6's own answer for `four_layer_stackup_kicad10.kicad_pcb`,
    /// captured unchanged, decodes to the stackup that board's file declares.
    /// The board and the capture are both KiCad's output; the fixture's README
    /// says how each was made.
    #[test]
    fn kicads_captured_answer_is_the_stackup_its_board_file_declares() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let captured = prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.commands.BoardStackupResponse".to_string(),
            value: include_bytes!("fixtures/four_layer_stackup_kicad10.ipc.bin").to_vec(),
        };
        let server = spawn_mock(move |request| {
            let command = request.message.expect("a command");
            if command.type_url.ends_with("GetBoardStackup") {
                return Some(reply_with(captured.clone()));
            }
            Some(ok_response())
        });
        let client = KiCadIpcClient::new(&server.url);

        let stackup = client
            .get_board_stackup_in(doc_for("four_layer_stackup_kicad10.kicad_pcb"))
            .expect("KiCad answered");

        common::assert_matches_file(
            &stackup,
            &fixtures.join("four_layer_stackup_kicad10.kicad_pcb"),
        );
        // What this board has that `live_ipc`'s two-layer stackup does not,
        // so a fixture that lost them would say so here.
        let kinds: Vec<_> = stackup
            .layers
            .iter()
            .filter_map(|l| l.dielectric_type.as_deref())
            .collect();
        assert_eq!(kinds, ["prepreg", "core", "prepreg"]);
        assert_eq!(
            stackup.layers.iter().filter(|l| l.kind == "copper").count(),
            4
        );
        assert_eq!(stackup.finish, "ENIG");
        assert!(stackup.impedance_controlled);
        assert_eq!(stackup.edge_connector, "beveled");
        assert!(stackup.has_edge_plating);
    }

    #[test]
    fn an_answer_with_no_body_is_refused_not_read_as_an_empty_stackup() {
        let server = spawn_mock(|_| Some(ok_response()));
        let client = KiCadIpcClient::new(&server.url);

        let error = client
            .get_board_stackup_in(doc_for("stack.kicad_pcb"))
            .expect_err("no body is no answer");

        assert!(
            format!("{error:#}").contains("returned no stackup"),
            "{error:#}"
        );
    }

    #[test]
    fn an_answer_of_another_type_is_refused() {
        let server = spawn_mock(|_| {
            Some(reply_with(builders::pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse::default(),
                "kiapi.board.commands.BoardEnabledLayersResponse",
            )))
        });
        let client = KiCadIpcClient::new(&server.url);

        let error = client
            .get_board_stackup_in(doc_for("stack.kicad_pcb"))
            .expect_err("a different message is not a stackup");

        assert!(
            format!("{error:#}").contains("not a BoardStackupResponse"),
            "{error:#}"
        );
    }

    #[test]
    fn a_response_carrying_no_stackup_is_refused_not_read_as_an_empty_one() {
        let server = spawn_mock(|_| {
            Some(reply_with(builders::pack_any(
                &kiapi::board::commands::BoardStackupResponse { stackup: None },
                "kiapi.board.commands.BoardStackupResponse",
            )))
        });
        let client = KiCadIpcClient::new(&server.url);

        let error = client
            .get_board_stackup_in(doc_for("stack.kicad_pcb"))
            .expect_err("a response with no stackup is no answer");

        assert!(
            format!("{error:#}").contains("carries no stackup"),
            "{error:#}"
        );
    }
}

// ─── Placed text: footprint fields and board-level text ──────────────────────
//
// A stateful mock: it holds footprints and board text the way KiCad sends
// them, applies UpdateItems by KIID, and answers the fresh read that follows,
// so "applied" is proven by readback through the real client code rather than
// by echoing the request. Behaviour flags simulate a KiCad that ignores an
// update, rejects it, or loses the font face on the way in.

#[derive(Default)]
struct TextBoard {
    footprints: Vec<kiapi::board::types::FootprintInstance>,
    texts: Vec<kiapi::board::types::BoardText>,
    updates: Vec<prost_types::Any>,
    begin_commits: usize,
    end_commits: Vec<kiapi::common::commands::CommitAction>,
    ignore_updates: bool,
    reject_updates: bool,
    drop_font_on_update: bool,
    /// Play a KiCad whose `UpdateItems` accepts a text but keeps the mirror
    /// flag and both alignments it already held. Whether a real KiCad honours
    /// those on update is unconfirmed (#202); this is the case the readback
    /// has to catch if it does not.
    keep_mirror_and_alignment_on_update: bool,
    refuse_bounding_boxes: bool,
}

/// Put `old`'s mirror flag and alignments back on `new`.
fn keep_mirror_and_alignment(
    old: Option<&kiapi::board::types::BoardText>,
    new: Option<&mut kiapi::board::types::BoardText>,
) {
    let (Some(old), Some(new)) = (old, new) else {
        return;
    };
    let old = old.text.as_ref().unwrap().attributes.as_ref().unwrap();
    let new = new.text.as_mut().unwrap().attributes.as_mut().unwrap();
    new.mirrored = old.mirrored;
    new.horizontal_alignment = old.horizontal_alignment;
    new.vertical_alignment = old.vertical_alignment;
}

const RAW_REVISION_TEXT: &str = "Rev ${REVISION}";

fn kicad_text(
    id: &str,
    text: &str,
    position_nm: (i64, i64),
    layer: kiapi::board::types::BoardLayer,
    font_name: &str,
    size_nm: (i64, i64),
) -> kiapi::board::types::BoardText {
    use kiapi::common::types as common;
    kiapi::board::types::BoardText {
        id: Some(kiid(id)),
        text: Some(common::Text {
            position: Some(common::Vector2 {
                x_nm: position_nm.0,
                y_nm: position_nm.1,
            }),
            attributes: Some(common::TextAttributes {
                font_name: font_name.to_string(),
                horizontal_alignment: common::HorizontalAlignment::HaLeft as i32,
                vertical_alignment: common::VerticalAlignment::VaBottom as i32,
                angle: Some(common::Angle {
                    value_degrees: 90.0,
                }),
                line_spacing: Some(1.0),
                stroke_width: Some(common::Distance { value_nm: 150_000 }),
                italic: false,
                bold: true,
                underlined: false,
                visible: true,
                mirrored: false,
                multiline: false,
                keep_upright: true,
                size: Some(common::Vector2 {
                    x_nm: size_nm.0,
                    y_nm: size_nm.1,
                }),
                color: None,
            }),
            text: text.to_string(),
            hyperlink: String::new(),
        }),
        layer: layer as i32,
        knockout: false,
        locked: common::LockedState::LsUnlocked as i32,
        parent: None,
        custom_properties: vec![],
    }
}

fn kicad_field(
    id: i32,
    name: &str,
    text: kiapi::board::types::BoardText,
    visible: bool,
) -> kiapi::board::types::Field {
    kiapi::board::types::Field {
        id: Some(kiapi::board::types::FieldId { id }),
        name: name.to_string(),
        text: Some(text),
        visible,
        custom_properties: vec![],
    }
}

/// A placed resistor as KiCad 10 sends it: four mandatory fields with full
/// attributes, a pad, and one user field in `definition.items`.
fn kicad_footprint(footprint_id: &str, reference: &str) -> kiapi::board::types::FootprintInstance {
    use kiapi::board::types::BoardLayer;
    let text = |suffix: &str, value: &str, layer| {
        kicad_text(
            &format!("{footprint_id}-{suffix}"),
            value,
            (98_500_000, 50_000_000),
            layer,
            "",
            (1_000_000, 1_000_000),
        )
    };
    kiapi::board::types::FootprintInstance {
        id: Some(kiid(footprint_id)),
        position: Some(kiapi::common::types::Vector2 {
            x_nm: 100_000_000,
            y_nm: 50_000_000,
        }),
        orientation: Some(kiapi::common::types::Angle {
            value_degrees: 90.0,
        }),
        layer: BoardLayer::BlFCu as i32,
        reference_field: Some(kicad_field(
            1,
            "Reference",
            text("ref", reference, BoardLayer::BlFSilkS),
            true,
        )),
        value_field: Some(kicad_field(
            2,
            "Value",
            text("val", "10k", BoardLayer::BlFFab),
            true,
        )),
        datasheet_field: Some(kicad_field(
            3,
            "Datasheet",
            text("ds", "~", BoardLayer::BlFFab),
            false,
        )),
        description_field: Some(kicad_field(
            4,
            "Description",
            text("desc", "Resistor", BoardLayer::BlFFab),
            false,
        )),
        definition: Some(kiapi::board::types::Footprint {
            items: vec![
                pad_at("1", 100.0, 50.0, "GND"),
                builders::pack_any(
                    &kicad_field(5, "MPN", text("mpn", "RC0402", BoardLayer::BlFFab), false),
                    "kiapi.board.types.Field",
                ),
            ],
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The board text the silkscreen clean-up has to move without loss: a custom
/// font face, a non-square glyph, and an unexpanded text variable.
fn revision_text() -> kiapi::board::types::BoardText {
    kicad_text(
        "rev-text",
        RAW_REVISION_TEXT,
        (20_000_000, 30_000_000),
        kiapi::board::types::BoardLayer::BlFSilkS,
        "Osifont",
        (1_200_000, 1_300_000),
    )
}

fn text_board() -> Arc<Mutex<TextBoard>> {
    Arc::new(Mutex::new(TextBoard {
        footprints: vec![
            kicad_footprint("fp-r1", "R1"),
            kicad_footprint("fp-r2", "R2"),
        ],
        texts: vec![revision_text()],
        ..Default::default()
    }))
}

/// Every text on the board by KIID: footprint fields and board text alike.
fn texts_by_kiid(board: &TextBoard) -> Vec<kiapi::board::types::BoardText> {
    let mut texts = board.texts.clone();
    for footprint in &board.footprints {
        for field in [
            &footprint.reference_field,
            &footprint.value_field,
            &footprint.datasheet_field,
            &footprint.description_field,
        ]
        .into_iter()
        .flatten()
        {
            texts.extend(field.text.clone());
        }
        for item in &footprint.definition.as_ref().unwrap().items {
            if builders::any_is(item, "kiapi.board.types.Field") {
                let field = kiapi::board::types::Field::decode(item.value.as_slice()).unwrap();
                texts.extend(field.text);
            }
        }
    }
    texts
}

fn spawn_text_board(board: Arc<Mutex<TextBoard>>) -> MockKicad {
    use kiapi::common::commands;
    spawn_mock(move |request| {
        let message = request.message.expect("request must pack a command");
        let command = message.type_url.rsplit('.').next().unwrap().to_string();
        let mut board = board.lock().unwrap();
        match command.as_str() {
            "GetOpenDocuments" => Some(open_board_response()),
            "GetItems" => {
                let request = commands::GetItems::decode(message.value.as_slice()).unwrap();
                let mut items = Vec::new();
                for kind in request.types {
                    if kind == kiapi::common::types::KiCadObjectType::KotPcbFootprint as i32 {
                        items.extend(board.footprints.iter().map(|footprint| {
                            builders::pack_any(footprint, "kiapi.board.types.FootprintInstance")
                        }));
                    } else if kind == kiapi::common::types::KiCadObjectType::KotPcbText as i32 {
                        items.extend(
                            board.texts.iter().map(|text| {
                                builders::pack_any(text, "kiapi.board.types.BoardText")
                            }),
                        );
                    }
                }
                Some(reply_with(builders::pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )))
            }
            "GetBoundingBox" => {
                if board.refuse_bounding_boxes {
                    return Some(unsupported_response(
                        kiapi::common::ApiStatusCode::AsUnhandled,
                    ));
                }
                let request = commands::GetBoundingBox::decode(message.value.as_slice()).unwrap();
                let known = texts_by_kiid(&board);
                let mut response = commands::GetBoundingBoxResponse::default();
                // Like KiCad, an unresolvable KIID is skipped, not failed.
                for id in request.items {
                    let Some(text) = known.iter().find(|text| text.id.as_ref() == Some(&id)) else {
                        continue;
                    };
                    let at = text.text.as_ref().unwrap().position.unwrap();
                    response.items.push(id);
                    response.boxes.push(kiapi::common::types::Box2 {
                        position: Some(kiapi::common::types::Vector2 {
                            x_nm: at.x_nm - 1_000_000,
                            y_nm: at.y_nm - 500_000,
                        }),
                        size: Some(kiapi::common::types::Vector2 {
                            x_nm: 2_000_000,
                            y_nm: 1_000_000,
                        }),
                    });
                }
                Some(reply_with(builders::pack_any(
                    &response,
                    "kiapi.common.commands.GetBoundingBoxResponse",
                )))
            }
            "BeginCommit" => {
                board.begin_commits += 1;
                Some(reply_with(builders::pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(kiid("text-commit")),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )))
            }
            "EndCommit" => {
                let request = commands::EndCommit::decode(message.value.as_slice()).unwrap();
                board.end_commits.push(request.action());
                Some(reply_with(builders::pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )))
            }
            "UpdateItems" => {
                let request = commands::UpdateItems::decode(message.value.as_slice()).unwrap();
                board.updates.extend(request.items.iter().cloned());
                let code = if board.reject_updates {
                    commands::ItemStatusCode::IscInvalidData
                } else {
                    commands::ItemStatusCode::IscOk
                };
                if !board.reject_updates && !board.ignore_updates {
                    for item in &request.items {
                        if builders::any_is(item, "kiapi.board.types.FootprintInstance") {
                            let mut updated = kiapi::board::types::FootprintInstance::decode(
                                item.value.as_slice(),
                            )
                            .unwrap();
                            let keep_style = board.keep_mirror_and_alignment_on_update;
                            let slot = board
                                .footprints
                                .iter_mut()
                                .find(|footprint| footprint.id == updated.id)
                                .expect("update names an existing footprint");
                            if keep_style {
                                for (old, new) in [
                                    (&slot.reference_field, &mut updated.reference_field),
                                    (&slot.value_field, &mut updated.value_field),
                                ] {
                                    keep_mirror_and_alignment(
                                        old.as_ref().and_then(|field| field.text.as_ref()),
                                        new.as_mut().and_then(|field| field.text.as_mut()),
                                    );
                                }
                            }
                            *slot = updated;
                        } else if builders::any_is(item, "kiapi.board.types.BoardText") {
                            let mut updated =
                                kiapi::board::types::BoardText::decode(item.value.as_slice())
                                    .unwrap();
                            if board.drop_font_on_update {
                                updated
                                    .text
                                    .as_mut()
                                    .unwrap()
                                    .attributes
                                    .as_mut()
                                    .unwrap()
                                    .font_name
                                    .clear();
                            }
                            let keep_style = board.keep_mirror_and_alignment_on_update;
                            let slot = board
                                .texts
                                .iter_mut()
                                .find(|text| text.id == updated.id)
                                .expect("update names an existing text");
                            if keep_style {
                                keep_mirror_and_alignment(Some(&*slot), Some(&mut updated));
                            }
                            *slot = updated;
                        } else {
                            panic!("unexpected update of {}", item.type_url);
                        }
                    }
                }
                Some(reply_with(builders::pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: request
                            .items
                            .iter()
                            .map(|_| commands::ItemUpdateResult {
                                status: Some(commands::ItemStatus {
                                    code: code as i32,
                                    error_message: if board.reject_updates {
                                        "rejected by mock".to_string()
                                    } else {
                                        String::new()
                                    },
                                }),
                                item: None,
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                )))
            }
            "SaveDocumentToString" => Some(unsupported_response(
                kiapi::common::ApiStatusCode::AsUnhandled,
            )),
            other => panic!("unexpected command {other}"),
        }
    })
}

fn text_client(mock: &MockKicad) -> (KiCadIpcClient, kiapi::common::types::DocumentSpecifier) {
    let client = KiCadIpcClient::new(&mock.url);
    let document = client
        .find_open_board(&mock_board("test.kicad_pcb"))
        .expect("bind the mock board");
    (client, document)
}

fn state(field: &copperpour_ipc::IpcFootprintField) -> &copperpour_ipc::IpcTextState {
    field.state.as_ref().expect("field is describable")
}

#[test]
fn footprint_fields_list_in_board_coordinates_with_kicad_boxes() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let listing = client
        .list_footprint_fields_in(document.clone(), Some("R1"))
        .expect("list one footprint");
    assert_eq!(listing.bounding_boxes_unavailable, None);
    let slots: Vec<&str> = listing.fields.iter().map(|f| f.slot.as_str()).collect();
    assert_eq!(
        slots,
        ["reference", "value", "datasheet", "description", "user"]
    );

    let reference = &listing.fields[0];
    assert_eq!(reference.footprint_reference, "R1");
    assert_eq!(reference.footprint_kiid, "fp-r1");
    assert_eq!(reference.kiid, "fp-r1-ref");
    assert!(reference.visible);
    let text = state(reference);
    // Board-absolute, exactly as KiCad sent it — not footprint-relative.
    assert_eq!((text.x_nm, text.y_nm), (98_500_000, 50_000_000));
    assert_eq!(text.layer, "F.SilkS");
    assert_eq!(text.horizontal_alignment, "left");
    assert!(text.keep_upright);
    assert_eq!(
        reference.bounding_box,
        Some(copperpour_ipc::IpcBox2 {
            min_x_nm: 97_500_000,
            min_y_nm: 49_500_000,
            max_x_nm: 99_500_000,
            max_y_nm: 50_500_000,
        })
    );
    assert_eq!(listing.fields[4].name, "MPN");
    assert!(!listing.fields[4].visible);

    let everything = client
        .list_footprint_fields_in(document, None)
        .expect("list every footprint");
    assert_eq!(everything.fields.len(), 10);
}

#[test]
fn a_listing_survives_a_kicad_that_will_not_measure_boxes() {
    let board = text_board();
    board.lock().unwrap().refuse_bounding_boxes = true;
    let mock = spawn_text_board(board);
    let (client, document) = text_client(&mock);

    let listing = client.list_board_texts_in(document).expect("list text");
    assert_eq!(listing.texts.len(), 1);
    assert_eq!(listing.texts[0].bounding_box, None);
    assert!(
        listing.bounding_boxes_unavailable.is_some(),
        "the reason the boxes are missing must be reported"
    );
}

#[test]
fn a_field_edit_changes_only_what_was_named_and_is_proven_by_readback() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                position_nm: Some((101_000_000, 47_000_000)),
                angle_degrees: Some(0.0),
                size_y_nm: Some(800_000),
                visible: Some(false),
                ..Default::default()
            },
        )
        .expect("edit applies");
    let copperpour_ipc::IpcTextEditOutcome::Applied { before, after } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    assert!(before.visible && !after.visible);
    let (before, after) = (state(&before).clone(), state(&after).clone());
    assert_eq!((after.x_nm, after.y_nm), (101_000_000, 47_000_000));
    assert_eq!(after.angle_degrees, 0.0);
    assert_eq!((after.size_x_nm, after.size_y_nm), (1_000_000, 800_000));
    // Unnamed properties travel back verbatim.
    assert_eq!(after.text, before.text);
    assert_eq!(after.stroke_width_nm, before.stroke_width_nm);
    assert_eq!(after.font_name, before.font_name);
    assert_eq!(after.bold, before.bold);
    assert_eq!(after.horizontal_alignment, before.horizontal_alignment);
    assert_eq!(after.layer, before.layer);

    let board = board.lock().unwrap();
    assert_eq!(board.updates.len(), 1, "one update for one edit");
    assert_eq!(board.begin_commits, 1);
    assert_eq!(
        board.end_commits,
        [kiapi::common::commands::CommitAction::CmaCommit],
        "one KiCad undo step"
    );
    // The footprint itself and its other fields were not touched.
    let r1 = &board.footprints[0];
    let pristine = kicad_footprint("fp-r1", "R1");
    assert_eq!(r1.position, pristine.position);
    assert_eq!(r1.orientation, pristine.orientation);
    assert_eq!(r1.value_field, pristine.value_field);
    assert_eq!(r1.definition, pristine.definition);
    assert_eq!(board.footprints[1], kicad_footprint("fp-r2", "R2"));
}

#[test]
fn an_edit_the_board_already_satisfies_sends_nothing() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                position_nm: Some((98_500_000, 50_000_000)),
                // The same direction KiCad holds as 90.
                angle_degrees: Some(-270.0),
                ..Default::default()
            },
        )
        .expect("no-op edit");
    assert!(
        matches!(
            outcome,
            copperpour_ipc::IpcTextEditOutcome::Unchanged { .. }
        ),
        "{outcome:?}"
    );
    let board = board.lock().unwrap();
    assert!(board.updates.is_empty());
    assert_eq!(board.begin_commits, 0);
}

#[test]
fn a_kicad_that_accepts_but_ignores_an_update_is_not_reported_as_success() {
    let board = text_board();
    board.lock().unwrap().ignore_updates = true;
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Value,
            &copperpour_ipc::IpcTextEdit {
                visible: Some(false),
                ..Default::default()
            },
        )
        .expect("an uncertain outcome, not an error");
    let copperpour_ipc::IpcTextEditOutcome::Uncertain {
        mismatches,
        observed,
        ..
    } = outcome
    else {
        panic!("expected Uncertain, got {outcome:?}");
    };
    assert_eq!(
        mismatches,
        ["value.visible: expected false, observed true".to_string()]
    );
    assert!(observed.expect("readback succeeded").visible);
}

#[test]
fn a_rejected_field_update_with_an_unchanged_board_is_a_refusal() {
    let board = text_board();
    board.lock().unwrap().reject_updates = true;
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let error = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                layer: Some("F.Fab".to_string()),
                ..Default::default()
            },
        )
        .expect_err("KiCad said no");
    let message = format!("{error:#}");
    assert!(message.contains("rejected by mock"), "{message}");
    assert!(message.contains("unchanged"), "{message}");
    assert_eq!(
        board.lock().unwrap().end_commits,
        [kiapi::common::commands::CommitAction::CmaDrop],
        "a failed batch is dropped, not published"
    );
}

#[test]
fn board_text_edit_keeps_font_non_square_size_and_raw_variable_text() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_board_text_in(
            document,
            "rev-text",
            &copperpour_ipc::IpcTextEdit {
                position_nm: Some((25_000_000, 31_500_000)),
                angle_degrees: Some(180.0),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .expect("edit applies");
    let copperpour_ipc::IpcTextEditOutcome::Applied { after, .. } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    let after = after.state.expect("describable");
    assert_eq!((after.x_nm, after.y_nm), (25_000_000, 31_500_000));
    assert_eq!(after.angle_degrees, 180.0);
    assert_eq!(after.text, RAW_REVISION_TEXT);
    assert_eq!(after.font_name, "Osifont");
    assert_eq!((after.size_x_nm, after.size_y_nm), (1_200_000, 1_300_000));

    // What went over the wire is the raw string, not an expansion.
    let board = board.lock().unwrap();
    let sent = kiapi::board::types::BoardText::decode(board.updates[0].value.as_slice()).unwrap();
    assert_eq!(sent.text.unwrap().text, RAW_REVISION_TEXT);
}

#[test]
fn caller_supplied_board_text_is_written_verbatim() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_board_text_in(
            document,
            "rev-text",
            &copperpour_ipc::IpcTextEdit {
                text: Some("Rev ${REVISION} / ${BOARD_NAME}".to_string()),
                size_x_nm: Some(1_000_000),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .expect("edit applies");
    let copperpour_ipc::IpcTextEditOutcome::Applied { after, .. } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    let after = after.state.unwrap();
    assert_eq!(after.text, "Rev ${REVISION} / ${BOARD_NAME}");
    assert_eq!((after.size_x_nm, after.size_y_nm), (1_000_000, 1_300_000));
}

#[test]
fn a_kicad_that_loses_the_font_face_is_reported_uncertain() {
    let board = text_board();
    board.lock().unwrap().drop_font_on_update = true;
    let mock = spawn_text_board(board);
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_board_text_in(
            document,
            "rev-text",
            &copperpour_ipc::IpcTextEdit {
                position_nm: Some((21_000_000, 30_000_000)),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .expect("an uncertain outcome, not an error");
    let copperpour_ipc::IpcTextEditOutcome::Uncertain { mismatches, .. } = outcome else {
        panic!("expected Uncertain, got {outcome:?}");
    };
    assert_eq!(
        mismatches,
        ["text.font_name: expected \"Osifont\", observed \"\"".to_string()]
    );
}

/// The case that prompted #202: a text moved to the back silkscreen stays
/// unmirrored until something can set the flag.
#[test]
fn board_text_style_attributes_are_written_and_proven_by_readback() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_board_text_in(
            document,
            "rev-text",
            &copperpour_ipc::IpcTextEdit {
                layer: Some("B.SilkS".to_string()),
                mirrored: Some(true),
                horizontal_alignment: Some(copperpour_ipc::IpcHorizontalAlignment::Right),
                vertical_alignment: Some(copperpour_ipc::IpcVerticalAlignment::Center),
                bold: Some(false),
                italic: Some(true),
                keep_upright: Some(false),
                knockout: Some(true),
                locked: Some(true),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .expect("edit applies");
    let copperpour_ipc::IpcTextEditOutcome::Applied { before, after } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    let (before, after) = (before.state.unwrap(), after.state.unwrap());
    assert_eq!(after.layer, "B.SilkS");
    assert!(after.mirrored && !before.mirrored);
    assert_eq!(after.horizontal_alignment, "right");
    assert_eq!(after.vertical_alignment, "center");
    assert!(!after.bold && after.italic && !after.keep_upright);
    assert!(after.knockout && after.locked);
    // The properties the edit did not name, the ones a delete-and-recreate
    // loses.
    assert_eq!(after.text, RAW_REVISION_TEXT);
    assert_eq!(after.font_name, "Osifont");
    assert_eq!((after.size_x_nm, after.size_y_nm), (1_200_000, 1_300_000));
    assert_eq!((after.x_nm, after.y_nm), (before.x_nm, before.y_nm));
    assert_eq!(after.angle_degrees, before.angle_degrees);
    assert_eq!(after.stroke_width_nm, before.stroke_width_nm);

    let board = board.lock().unwrap();
    assert_eq!(board.updates.len(), 1, "one update for one edit");
    let sent = kiapi::board::types::BoardText::decode(board.updates[0].value.as_slice()).unwrap();
    assert_eq!(
        sent.locked,
        kiapi::common::types::LockedState::LsLocked as i32
    );
    assert!(sent.knockout);
    assert!(sent.text.unwrap().attributes.unwrap().mirrored);
}

/// Item 3 of #202: one edit moves a text to the back and mirrors it, and the
/// same option on the way back to the front clears the flag.
#[test]
fn mirroring_to_match_the_layer_sets_and_clears_the_flag_with_the_side() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);
    let to = |layer: &str| copperpour_ipc::IpcTextEdit {
        layer: Some(layer.to_string()),
        mirror_to_match_layer: true,
        ..Default::default()
    };
    let applied = |outcome: copperpour_ipc::IpcTextEditOutcome<
        copperpour_ipc::IpcBoardTextItem,
    >| match outcome {
        copperpour_ipc::IpcTextEditOutcome::Applied { after, .. } => after,
        other => panic!("expected Applied, got {other:?}"),
    };

    let after = applied(
        client
            .edit_board_text_in(document.clone(), "rev-text", &to("B.SilkS"), |_| Ok(()))
            .expect("to the back"),
    );
    let text = after.state.unwrap();
    assert_eq!((text.layer.as_str(), text.mirrored), ("B.SilkS", true));
    // The option changes the flag and the layer, not the placement.
    assert_eq!((text.x_nm, text.y_nm), (20_000_000, 30_000_000));
    assert_eq!(text.angle_degrees, 90.0);
    assert_eq!(text.horizontal_alignment, "left");

    let after = applied(
        client
            .edit_board_text_in(document.clone(), "rev-text", &to("F.SilkS"), |_| Ok(()))
            .expect("back to the front"),
    );
    let text = after.state.unwrap();
    assert_eq!((text.layer.as_str(), text.mirrored), ("F.SilkS", false));

    // A footprint field takes the same option.
    let outcome = client
        .edit_footprint_field_in(
            document.clone(),
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &to("B.SilkS"),
        )
        .expect("field to the back");
    let copperpour_ipc::IpcTextEditOutcome::Applied { after, .. } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    assert_eq!(
        (state(&after).layer.as_str(), state(&after).mirrored),
        ("B.SilkS", true)
    );

    // Nothing to do is nothing sent: the field is already mirrored on the back.
    let sent = board.lock().unwrap().updates.len();
    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                mirror_to_match_layer: true,
                ..Default::default()
            },
        )
        .expect("no-op");
    assert!(
        matches!(
            outcome,
            copperpour_ipc::IpcTextEditOutcome::Unchanged { .. }
        ),
        "{outcome:?}"
    );
    assert_eq!(board.lock().unwrap().updates.len(), sent);
}

#[test]
fn a_font_face_is_replaced_or_cleared_for_the_stroke_font() {
    let board = text_board();
    let mock = spawn_text_board(board);
    let (client, document) = text_client(&mock);
    for (font, expected) in [("Arial", "Arial"), ("", "")] {
        let outcome = client
            .edit_board_text_in(
                document.clone(),
                "rev-text",
                &copperpour_ipc::IpcTextEdit {
                    font_name: Some(font.to_string()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .expect("edit applies");
        let copperpour_ipc::IpcTextEditOutcome::Applied { after, .. } = outcome else {
            panic!("expected Applied, got {outcome:?}");
        };
        assert_eq!(after.state.unwrap().font_name, expected);
    }
}

/// Nobody has confirmed that KiCad's `UpdateItems` honours `mirrored` and
/// the alignments (#202). If it does not, the edit must not read as success.
#[test]
fn a_kicad_that_keeps_the_old_mirror_flag_and_alignment_is_reported_uncertain() {
    let board = text_board();
    board.lock().unwrap().keep_mirror_and_alignment_on_update = true;
    let mock = spawn_text_board(board);
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_board_text_in(
            document.clone(),
            "rev-text",
            &copperpour_ipc::IpcTextEdit {
                mirrored: Some(true),
                horizontal_alignment: Some(copperpour_ipc::IpcHorizontalAlignment::Center),
                position_nm: Some((21_000_000, 30_000_000)),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .expect("an uncertain outcome, not an error");
    let copperpour_ipc::IpcTextEditOutcome::Uncertain {
        mismatches,
        observed,
        ..
    } = outcome
    else {
        panic!("expected Uncertain, got {outcome:?}");
    };
    assert_eq!(
        mismatches,
        [
            "text.horizontal_alignment: expected \"center\", observed \"left\"".to_string(),
            "text.mirrored: expected true, observed false".to_string(),
        ]
    );
    // The part KiCad did apply is in the evidence, not hidden.
    assert_eq!(observed.unwrap().state.unwrap().x_nm, 21_000_000);

    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                mirrored: Some(true),
                ..Default::default()
            },
        )
        .expect("an uncertain outcome, not an error");
    let copperpour_ipc::IpcTextEditOutcome::Uncertain { mismatches, .. } = outcome else {
        panic!("expected Uncertain, got {outcome:?}");
    };
    assert_eq!(
        mismatches,
        ["reference.mirrored: expected true, observed false".to_string()]
    );
}

#[test]
fn a_field_takes_the_same_style_attributes_and_keeps_the_rest_of_its_footprint() {
    let board = text_board();
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);

    let outcome = client
        .edit_footprint_field_in(
            document,
            "R1",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &copperpour_ipc::IpcTextEdit {
                layer: Some("B.SilkS".to_string()),
                mirrored: Some(true),
                horizontal_alignment: Some(copperpour_ipc::IpcHorizontalAlignment::Center),
                vertical_alignment: Some(copperpour_ipc::IpcVerticalAlignment::Center),
                bold: Some(false),
                keep_upright: Some(false),
                font_name: Some("Osifont".to_string()),
                ..Default::default()
            },
        )
        .expect("edit applies");
    let copperpour_ipc::IpcTextEditOutcome::Applied { before, after } = outcome else {
        panic!("expected Applied, got {outcome:?}");
    };
    let (before, after) = (state(&before).clone(), state(&after).clone());
    assert!(after.mirrored);
    assert_eq!(after.layer, "B.SilkS");
    assert_eq!(after.horizontal_alignment, "center");
    assert_eq!(after.vertical_alignment, "center");
    assert!(before.bold && !after.bold);
    assert!(before.keep_upright && !after.keep_upright);
    assert_eq!(after.font_name, "Osifont");
    assert_eq!(after.text, "R1");
    assert_eq!((after.x_nm, after.y_nm), (before.x_nm, before.y_nm));
    assert_eq!(after.stroke_width_nm, before.stroke_width_nm);

    let board = board.lock().unwrap();
    let pristine = kicad_footprint("fp-r1", "R1");
    assert_eq!(board.footprints[0].value_field, pristine.value_field);
    assert_eq!(board.footprints[0].definition, pristine.definition);
    assert_eq!(board.footprints[1], kicad_footprint("fp-r2", "R2"));
}

#[test]
fn unknown_targets_and_preflight_refusals_write_nothing() {
    let board = text_board();
    {
        let mut board = board.lock().unwrap();
        board.footprints[1].value_field = None;
    }
    let mock = spawn_text_board(board.clone());
    let (client, document) = text_client(&mock);
    let move_it = copperpour_ipc::IpcTextEdit {
        position_nm: Some((1, 1)),
        ..Default::default()
    };

    let error = client
        .edit_footprint_field_in(
            document.clone(),
            "R99",
            copperpour_ipc::IpcFootprintFieldSlot::Reference,
            &move_it,
        )
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<copperpour_ipc::client::FootprintTargetError>(),
            Some(copperpour_ipc::client::FootprintTargetError::Missing { .. })
        ),
        "{error:#}"
    );

    let error = client
        .edit_footprint_field_in(
            document.clone(),
            "R2",
            copperpour_ipc::IpcFootprintFieldSlot::Value,
            &move_it,
        )
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<copperpour_ipc::client::TextTargetError>(),
            Some(copperpour_ipc::client::TextTargetError::MissingField { .. })
        ),
        "{error:#}"
    );

    let error = client
        .edit_board_text_in(document.clone(), "no-such-text", &move_it, |_| Ok(()))
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<copperpour_ipc::client::TextTargetError>(),
            Some(copperpour_ipc::client::TextTargetError::MissingBoardText { .. })
        ),
        "{error:#}"
    );

    // A footprint field's KIID is not a board text.
    let error = client
        .edit_board_text_in(document.clone(), "fp-r1-ref", &move_it, |_| Ok(()))
        .unwrap_err();
    assert!(
        error
            .downcast_ref::<copperpour_ipc::client::TextTargetError>()
            .is_some(),
        "{error:#}"
    );

    let error = client
        .edit_board_text_in(document, "rev-text", &move_it, |before| {
            assert_eq!(before.state.as_ref().unwrap().text, RAW_REVISION_TEXT);
            anyhow::bail!("preflight says no")
        })
        .unwrap_err();
    assert_eq!(format!("{error:#}"), "preflight says no");

    let board = board.lock().unwrap();
    assert!(board.updates.is_empty(), "no refusal may write");
    assert_eq!(board.begin_commits, 0);
}

/// #1198: KiCad answers `SaveDocument` only once the board is written, which
/// on a slow disk takes longer than the 30 s every other command waits. The
/// save waits longer for its reply; another command answered as late still
/// gives up at the usual bound.
///
/// Ignored by default: it necessarily waits 62 s (past NNG's default 60 s
/// request resend timer). Fast coverage of the timeout and resend wiring runs
/// by default in
/// `client::commit::concurrency_tests::a_save_waits_longer_than_other_commands_and_disables_resend`.
/// Run explicitly with:
/// `cargo test -p copperpour-ipc --test mock_server_test -- --ignored`
#[test]
#[ignore = "takes ~62s (past NNG's 60s resend timer) by design"]
fn a_save_waits_longer_for_its_reply_than_other_commands() {
    // Past NNG's 60 s request resend timer, inside the save's 120 s: a save
    // sent with the resend timer on would reach KiCad twice.
    const LATE_SAVE: Duration = Duration::from_secs(62);
    // Just past the 30 s that other commands wait.
    const LATE_LOOKUP: Duration = Duration::from_secs(35);
    let saves = Arc::new(Mutex::new(0));
    let late_save = spawn_mock({
        let saves = Arc::clone(&saves);
        move |request| {
            let command = request.message.unwrap();
            if command.type_url.ends_with("GetOpenDocuments") {
                return Some(open_board_response());
            }
            assert!(command.type_url.ends_with("common.commands.SaveDocument"));
            *saves.lock().unwrap() += 1;
            std::thread::sleep(LATE_SAVE);
            Some(ok_response())
        }
    });
    let late_lookup = spawn_mock(|request| {
        assert!(
            request
                .message
                .unwrap()
                .type_url
                .ends_with("GetOpenDocuments")
        );
        std::thread::sleep(LATE_LOOKUP);
        Some(open_board_response())
    });

    let save = std::thread::spawn({
        let url = late_save.url.clone();
        move || KiCadIpcClient::new(&url).save_board()
    });
    let started = std::time::Instant::now();
    let lookup = KiCadIpcClient::new(&late_lookup.url).get_open_documents();
    let lookup_waited = started.elapsed();

    let error = lookup.expect_err("a lookup answered after its wait has no reply");
    assert!(
        error
            .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
            .is_some(),
        "{error:#}"
    );
    assert!(
        lookup_waited < LATE_LOOKUP,
        "the lookup waited {lookup_waited:?}"
    );
    save.join()
        .unwrap()
        .expect("the save's late reply arrives within its wait");
    assert_eq!(*saves.lock().unwrap(), 1, "the save is sent once");
}

/// Every page size KiCad 11 can name, by the name it writes in `(paper …)`
/// (`PAGE_SIZE_TYPE`, `include/page_info.h`), and a value it cannot.
#[test]
fn page_settings_name_the_paper_as_the_board_file_does() {
    let names = [
        "A5", "A4", "A3", "A2", "A1", "A0", "A", "B", "C", "D", "E", "GERBER", "USLetter",
        "USLegal", "USLedger", "User",
    ];
    let page = |page_size: i32, orientation: i32| {
        let mock = spawn_mock(move |request| {
            assert!(
                request
                    .message
                    .unwrap()
                    .type_url
                    .ends_with("GetPageSettings")
            );
            Some(reply_with(builders::pack_any(
                &kiapi::common::types::PageSettings {
                    page_size,
                    orientation,
                    ..Default::default()
                },
                "kiapi.common.types.PageSettings",
            )))
        });
        KiCadIpcClient::new(&mock.url).get_page_settings_in(doc_for("test.kicad_pcb"))
    };
    for (value, name) in (1..).zip(names) {
        let settings = page(value, 1 + value % 2).unwrap();
        assert_eq!((settings.paper, settings.portrait), (name, value % 2 == 1));
    }
    for unknown in [0, 17] {
        let error = page(unknown, 1).unwrap_err().to_string();
        assert!(error.contains("names no known page size"), "{error}");
        let error = page(2, 3 * unknown).unwrap_err().to_string();
        assert!(error.contains("names no known orientation"), "{error}");
    }
}
