//! Shared scaffolding for this module's tests: a `ToolContext` pointed at a
//! given IPC address, and a mock KiCad that answers `GetOpenDocuments` with
//! one board and delegates every other command to the test.
use crate::tools::ToolContext;

use crate::router::ToolRouter;
use crate::test_support::MockIpcServer;
use crate::tools::ServerConfig;
use copperpour_ipc::gen::kiapi;
use std::sync::Arc;

/// An empty `address` classifies as transport-unreachable, which is the
/// file-editing path — no live KiCad needed.
pub fn ctx_talking_to(address: String) -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: address,
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::new()),
    )
}

/// A rep0 endpoint playing a KiCad that holds `board` open. `respond`
/// answers the commands the test cares about and returns `None` for the
/// rest; the socket, the envelope, and the `GetOpenDocuments` answer are
/// handled here so each test only writes its own command arms.
pub fn spawn_kicad_holding_board(
    board: &std::path::Path,
    respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    spawn_kicad_holding_boards(&[board], respond)
}

/// What KiCad 10.0.5 answers `GetItems` with for a class it will not list
/// on a board (tables and generators among them), measured 2026-10-03.
pub const KICAD_CLASS_REFUSAL: &str = "none of the requested types are valid for a Board object";

/// As [`spawn_kicad_holding_board`], refusing `GetItems` for each class in
/// `refused` with `AS_BAD_REQUEST` and [`KICAD_CLASS_REFUSAL`], as KiCad
/// 10.0.5 refuses tables and generators.
pub fn spawn_kicad_holding_board_refusing(
    board: &std::path::Path,
    refused: Vec<kiapi::common::types::KiCadObjectType>,
    respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    spawn_kicad_holding_board_with_reply_override(board, refused, |_| None, respond)
}

/// Also let a test replace the IPC envelope for selected commands.
pub fn spawn_kicad_holding_board_with_reply_override(
    board: &std::path::Path,
    refused: Vec<kiapi::common::types::KiCadObjectType>,
    override_reply: impl Fn(&prost_types::Any) -> Option<kiapi::common::ApiResponse> + Send + 'static,
    respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    use prost::Message;
    let documents = vec![board_document(&board.to_string_lossy())];
    MockIpcServer::spawn("board-refusing-classes", move |request| {
        let command = request.message.expect("a command");
        let reply = |status: kiapi::common::ApiStatusCode, error: &str, message| {
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: status as i32,
                    error_message: error.to_string(),
                }),
                header: None,
                message,
            }
        };
        if let Some(response) = override_reply(&command) {
            return response;
        }
        if command.type_url.ends_with("GetOpenDocuments") {
            return reply(
                kiapi::common::ApiStatusCode::AsOk,
                "",
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: documents.clone(),
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )),
            );
        }
        if command.type_url.ends_with("GetItems") {
            let asked = kiapi::common::commands::GetItems::decode(command.value.as_slice())
                .expect("GetItems request");
            if refused
                .iter()
                .any(|kind| asked.types.contains(&(*kind as i32)))
            {
                return reply(
                    kiapi::common::ApiStatusCode::AsBadRequest,
                    KICAD_CLASS_REFUSAL,
                    None,
                );
            }
        }
        reply(
            kiapi::common::ApiStatusCode::AsOk,
            "",
            respond(&command).or_else(|| empty_saved_board(&command)),
        )
    })
}

/// The board text [`empty_saved_board`] answers with.
pub const EMPTY_SAVED_BOARD: &str =
    "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n)\n";

/// KiCad's answer to a `SaveDocumentToString` the test left unanswered: a
/// board with nothing on it. A tool that reads the board text before it
/// edits a footprint (the groups a footprint owns, #701) then finds
/// nothing to refuse; a test about that read answers it itself.
pub fn empty_saved_board(command: &prost_types::Any) -> Option<prost_types::Any> {
    use prost::Message;
    if !command.type_url.ends_with("SaveDocumentToString") {
        return None;
    }
    let request = kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
        .expect("SaveDocumentToString request");
    Some(copperpour_ipc::builders::pack_any(
        &kiapi::common::commands::SavedDocumentResponse {
            document: request.document,
            contents: EMPTY_SAVED_BOARD.to_string(),
        },
        "kiapi.common.commands.SavedDocumentResponse",
    ))
}

/// As [`spawn_kicad_holding_board`], for the two answers that are not
/// "the board you asked about": some other project, and nothing at all.
pub fn spawn_kicad_holding_boards(
    boards: &[&std::path::Path],
    respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    spawn_kicad_reporting_documents(
        boards
            .iter()
            .map(|board| board_document(&board.to_string_lossy()))
            .collect(),
        respond,
    )
}

/// KiCad's answer to a `GetBoundingBox` request: one box for each KIID the
/// request names, in its order, and nothing else. An empty request gets an
/// empty answer, which is what KiCad 10.0.5 does on every board and why an
/// empty request can never measure one (#688). `box_of` gives each KIID's
/// box as `(x, y, width, height)` in millimetres.
pub fn kicad_bounding_boxes(
    command: &prost_types::Any,
    box_of: impl Fn(&str) -> (f64, f64, f64, f64),
) -> prost_types::Any {
    use prost::Message;
    let request = kiapi::common::commands::GetBoundingBox::decode(command.value.as_slice())
        .expect("GetBoundingBox request");
    let boxes = request
        .items
        .iter()
        .map(|id| {
            let (x, y, w, h) = box_of(&id.value);
            kiapi::common::types::Box2 {
                position: Some(copperpour_ipc::builders::vec2(x, y)),
                size: Some(copperpour_ipc::builders::vec2(w, h)),
            }
        })
        .collect();
    copperpour_ipc::builders::pack_any(
        &kiapi::common::commands::GetBoundingBoxResponse {
            items: request.items,
            boxes,
        },
        "kiapi.common.commands.GetBoundingBoxResponse",
    )
}

/// One item as `GetItems` lists it: a message of the type KiCad answers `kind` with, carrying
/// only its KIID.
pub fn listed_item(kind: kiapi::common::types::KiCadObjectType, kiid: &str) -> prost_types::Any {
    let id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    use kiapi::board::types as board;
    match kind {
        kiapi::common::types::KiCadObjectType::KotPcbFootprint => {
            copperpour_ipc::builders::pack_any(
                &board::FootprintInstance {
                    id,
                    ..Default::default()
                },
                "kiapi.board.types.FootprintInstance",
            )
        }
        kiapi::common::types::KiCadObjectType::KotPcbShape => copperpour_ipc::builders::pack_any(
            &board::BoardGraphicShape {
                id,
                ..Default::default()
            },
            "kiapi.board.types.BoardGraphicShape",
        ),
        kiapi::common::types::KiCadObjectType::KotPcbTrace => copperpour_ipc::builders::pack_any(
            &board::Track {
                id,
                ..Default::default()
            },
            "kiapi.board.types.Track",
        ),
        kiapi::common::types::KiCadObjectType::KotPcbTable => copperpour_ipc::builders::pack_any(
            &board::Table {
                id,
                column_count: 1,
                column_widths: vec![20_000_000],
                locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                ..Default::default()
            },
            "kiapi.board.types.Table",
        ),
        other => panic!("the double lists no {other:?}"),
    }
}

/// One open PCB document in the form KiCad sends: a `board_filename` and,
/// when the name is relative, the project directory that places it.
pub fn board_document(filename: &str) -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        project: None,
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                filename.to_string(),
            ),
        ),
    }
}

/// As [`spawn_kicad_holding_boards`], but the caller supplies the open
/// documents verbatim — including the shapes Copperpour cannot place on
/// disk, which is the whole subject of the ambiguity gate.
pub fn spawn_kicad_reporting_documents(
    documents: Vec<kiapi::common::types::DocumentSpecifier>,
    respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    MockIpcServer::spawn("board-documents", move |request| {
        let command = request.message.expect("a command");
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: documents.clone(),
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else {
            respond(&command).or_else(|| empty_saved_board(&command))
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    })
}

/// Every item a [`spawn_kicad_holding_items`] board holds, and how many of
/// each mutating command it received.
#[derive(Default)]
pub struct ItemStore {
    pub items: Vec<prost_types::Any>,
    pub creates: usize,
    pub updates: usize,
    pub deletes: usize,
    /// The last KIID number `CreateItems` handed out.
    pub next_id: usize,
}

/// The KIID of a via, track, arc or footprint message.
pub fn item_kiid(item: &prost_types::Any) -> Option<String> {
    use kiapi::board::types as board;
    use prost::Message;
    let id = if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Via") {
        board::Via::decode(item.value.as_slice()).ok()?.id
    } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Track") {
        board::Track::decode(item.value.as_slice()).ok()?.id
    } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Arc") {
        board::Arc::decode(item.value.as_slice()).ok()?.id
    } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.FootprintInstance") {
        board::FootprintInstance::decode(item.value.as_slice())
            .ok()?
            .id
    } else {
        None
    };
    id.map(|id| id.value)
}

/// A KiCad holding `board` whose items live in `store`: `GetItems` lists
/// them by class, `CreateItems` gives each new item a KIID and keeps it,
/// `UpdateItems` replaces by KIID, `DeleteItems` removes, and commits
/// succeed. `GetNets` names `nets`. `settle` runs on every created or
/// updated item before it is stored, standing in for what KiCad does on
/// commit — re-netting a via that landed on another net's copper, say.
/// `extra` is asked first and answers any other command it knows, such as
/// `FlipItems`, against the same store.
pub fn spawn_kicad_holding_items(
    board: &std::path::Path,
    nets: Vec<&'static str>,
    store: std::sync::Arc<std::sync::Mutex<ItemStore>>,
    settle: impl Fn(&mut prost_types::Any) + Send + 'static,
    extra: impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static,
) -> MockIpcServer {
    use copperpour_ipc::builders::{any_is, pack_any};
    use kiapi::common::commands;
    use kiapi::common::types::KiCadObjectType as Kot;
    use prost::Message;

    let with_id = move |item: &mut prost_types::Any, id: String| {
        use kiapi::board::types as board;
        let kiid = Some(kiapi::common::types::Kiid { value: id });
        if any_is(item, "kiapi.board.types.Via") {
            let mut via = board::Via::decode(item.value.as_slice()).unwrap();
            via.id = kiid;
            *item = pack_any(&via, "kiapi.board.types.Via");
        } else if any_is(item, "kiapi.board.types.Track") {
            let mut track = board::Track::decode(item.value.as_slice()).unwrap();
            track.id = kiid;
            *item = pack_any(&track, "kiapi.board.types.Track");
        } else if any_is(item, "kiapi.board.types.Arc") {
            let mut arc = board::Arc::decode(item.value.as_slice()).unwrap();
            arc.id = kiid;
            *item = pack_any(&arc, "kiapi.board.types.Arc");
        } else if any_is(item, "kiapi.board.types.FootprintInstance") {
            let mut fp = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
            fp.id = kiid;
            *item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
        }
    };
    let ok_status = || {
        Some(commands::ItemStatus {
            code: commands::ItemStatusCode::IscOk as i32,
            error_message: String::new(),
        })
    };
    spawn_kicad_holding_board(board, move |command| {
        let mut held = store.lock().unwrap();
        if let Some(answer) = extra(command, &mut held) {
            return Some(answer);
        }
        let url = command.type_url.as_str();
        if url.ends_with("GetNets") {
            return Some(pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: nets
                        .iter()
                        .enumerate()
                        .map(|(code, name)| copperpour_ipc::builders::net(name, code as i32))
                        .collect(),
                },
                "kiapi.board.commands.NetsResponse",
            ));
        }
        if url.ends_with("BeginCommit") {
            return Some(pack_any(
                &commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "mock-commit".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ));
        }
        if url.ends_with("EndCommit") {
            return Some(pack_any(
                &commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            ));
        }
        if url.ends_with("GetItems") {
            let request = commands::GetItems::decode(command.value.as_slice()).unwrap();
            let wants = |kind: Kot| request.types.contains(&(kind as i32));
            let items = held
                .items
                .iter()
                .filter(|item| {
                    (wants(Kot::KotPcbVia) && any_is(item, "kiapi.board.types.Via"))
                        || (wants(Kot::KotPcbTrace) && any_is(item, "kiapi.board.types.Track"))
                        || (wants(Kot::KotPcbArc) && any_is(item, "kiapi.board.types.Arc"))
                        || (wants(Kot::KotPcbFootprint)
                            && any_is(item, "kiapi.board.types.FootprintInstance"))
                        || (wants(Kot::KotPcbGroup) && any_is(item, "kiapi.board.types.Group"))
                })
                .cloned()
                .collect();
            return Some(pack_any(
                &commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            ));
        }
        if url.ends_with("GetItemsById") {
            let request = commands::GetItemsById::decode(command.value.as_slice()).unwrap();
            let ids: Vec<String> = request.items.into_iter().map(|id| id.value).collect();
            let items = held
                .items
                .iter()
                .filter(|item| item_kiid(item).is_some_and(|id| ids.contains(&id)))
                .cloned()
                .collect();
            return Some(pack_any(
                &commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            ));
        }
        if url.ends_with("CreateItems") {
            let request = commands::CreateItems::decode(command.value.as_slice()).unwrap();
            held.creates += 1;
            let mut created = Vec::new();
            for mut item in request.items {
                held.next_id += 1;
                with_id(&mut item, format!("created-{}", held.next_id));
                let reply = item.clone();
                settle(&mut item);
                held.items.push(item);
                created.push(commands::ItemCreationResult {
                    status: ok_status(),
                    item: Some(reply),
                });
            }
            return Some(pack_any(
                &commands::CreateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items: created,
                },
                "kiapi.common.commands.CreateItemsResponse",
            ));
        }
        if url.ends_with("UpdateItems") {
            let request = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
            held.updates += 1;
            let mut updated = Vec::new();
            for mut item in request.items {
                let id = item_kiid(&item);
                settle(&mut item);
                if let Some(slot) = held
                    .items
                    .iter_mut()
                    .find(|existing| item_kiid(existing) == id)
                {
                    *slot = item.clone();
                }
                updated.push(commands::ItemUpdateResult {
                    status: ok_status(),
                    item: Some(item),
                });
            }
            return Some(pack_any(
                &commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items: updated,
                },
                "kiapi.common.commands.UpdateItemsResponse",
            ));
        }
        if url.ends_with("DeleteItems") {
            let request = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
            held.deletes += 1;
            let ids: Vec<String> = request.item_ids.into_iter().map(|id| id.value).collect();
            held.items
                .retain(|item| !item_kiid(item).is_some_and(|id| ids.contains(&id)));
            return Some(pack_any(
                &commands::DeleteItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    deleted_items: vec![],
                },
                "kiapi.common.commands.DeleteItemsResponse",
            ));
        }
        None
    })
}
