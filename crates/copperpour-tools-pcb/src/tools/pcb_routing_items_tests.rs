//! A fake KiCad holding routing, shared by the `set_routing_lock`,
//! `delete_routing` and `set_routing_net` served-dispatch tests.
use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::{
    board_document, spawn_kicad_holding_board_with_reply_override,
};
use copperpour_ipc::proto::kiapi::board::commands as board_commands;
use copperpour_ipc::proto::kiapi::board::types::{BoardLayer, Group, Net, NetCode};
use copperpour_ipc::proto::kiapi::common::commands;
use copperpour_ipc::proto::kiapi::common::types::{
    Distance, ItemHeader, ItemRequestStatus, Kiid, Vector2,
};
use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
use std::sync::{Arc as Shared, Mutex};

const BOARD: &str =
    include_str!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.kicad_pcb");
/// KiCad 10.0.8's `GetItems` answer for that board's pads and via (see the
/// fixture's README).
const CAPTURE: &[u8] =
    include_bytes!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.ipc.bin");

/// Each UUID has a hex letter, so it changes when written in capitals.
pub(crate) const GND_TRACK_1: &str = "a0000000-0000-4000-8000-000000000001";
pub(crate) const GND_TRACK_2: &str = "a0000000-0000-4000-8000-000000000002";
pub(crate) const ROW1_TRACK: &str = "a0000000-0000-4000-8000-000000000003";
pub(crate) const ROW1_ARC: &str = "a0000000-0000-4000-8000-000000000004";
pub(crate) const GND_VIA: &str = "a0000000-0000-4000-8000-000000000005";
pub(crate) const ROW1_VIA: &str = "a0000000-0000-4000-8000-000000000006";

#[derive(Default)]
pub(crate) struct State {
    pub(crate) items: BTreeMap<String, Item>,
    pub(crate) nets: Vec<Net>,
    /// The vias a stitching area on the board generated.
    pub(crate) generated: Vec<&'static str>,
    precommit: Option<BTreeMap<String, Item>>,
    /// Every request the client sent, the open-documents query included.
    pub(crate) requests: usize,
    pub(crate) commits: usize,
    pub(crate) drops: usize,
    pub(crate) updates: usize,
    pub(crate) deletes: usize,
    pub(crate) generation: u32,
    /// The board changes between the dry run and the commit's own check.
    pub(crate) race: bool,
    /// The board text stays as first read, whatever happens to the items, so
    /// only the item comparison can see a change.
    pub(crate) freeze_text: bool,
    frozen_text: Option<String>,
    /// When the commit opens, this item moves by a nanometre.
    pub(crate) hidden_race: Option<&'static str>,
    /// When the commit opens, this item is locked, as by a concurrent edit.
    pub(crate) lock_on_commit: Option<&'static str>,
    /// When the commit opens, this item is deleted, as by a concurrent edit.
    pub(crate) vanish_on_commit: Option<&'static str>,
    /// When the commit opens, update this net's code (or remove it when code == 0).
    pub(crate) change_net_on_commit: Option<(String, i32)>,
    /// KiCad's `GetItemsById` rows come without their ids.
    pub(crate) idless_by_id: bool,
    /// KiCad refuses every item of an update or deletion.
    pub(crate) refuse: bool,
    /// KiCad refuses the Nth `UpdateItems` call (1-based).
    pub(crate) fail_nth_update: Option<usize>,
    /// KiCad acknowledges an update or deletion but keeps the items as they were.
    pub(crate) ignore: bool,
    /// KiCad ignores the Nth `UpdateItems` call (1-based).
    pub(crate) ignore_nth_update: Option<usize>,
    /// KiCad refuses every item of an update or deletion, yet applies it, and
    /// dropping the commit does not undo it.
    pub(crate) refuse_but_apply: bool,
    /// Strip `Net.code` when storing updated items (KiCad 10.0.6 readback).
    pub(crate) strip_net_code_on_update: bool,
    /// KiCad publishes the commit but answers without an `EndCommitResponse`.
    pub(crate) untyped_publish: bool,
    /// KiCad answers `GetItems` with no payload at all.
    pub(crate) untyped_inventory: bool,
    /// KiCad answers `GetNets` with no payload at all.
    pub(crate) untyped_nets: bool,
    pub(crate) groups: Vec<Group>,
    /// KiCad answers the `GetItems` for groups with no payload at all.
    pub(crate) untyped_groups: bool,
    /// KiCad's `GetItems` reply names another board in its header.
    pub(crate) other_board_inventory: bool,
    /// KiCad's `GetItemsById` reply names another board in its header.
    pub(crate) other_board_by_id: bool,
    /// KiCad's `GetItemsById` reply also holds this item, which nobody asked
    /// for.
    pub(crate) extra_by_id: Option<&'static str>,
    /// The board text read before any commit names another board.
    pub(crate) other_board_text_first: bool,
    /// The board text read inside the commit names another board.
    pub(crate) other_board_text_inside: bool,
    /// A `GetItems` or `GetItemsById` read before any commit gets a reply
    /// without a status.
    pub(crate) lost_selection_read: bool,
    /// A `GetNets` read before any commit gets a reply without a status.
    pub(crate) lost_nets_read: bool,
    /// A `GetNets` read inside an open commit gets a reply without a status.
    pub(crate) lost_nets_in_commit: bool,
    /// The first board read, before any commit, gets a reply without a
    /// status.
    pub(crate) lost_first_read: bool,
    /// KiCad opens the commit but answers `BeginCommit` without a
    /// `BeginCommitResponse`, so the client has no commit id to drop.
    pub(crate) untyped_begin: bool,
    /// A board read inside an open commit gets a reply without a status, so
    /// the client cannot tell what happened to it.
    pub(crate) lost_read_in_commit: bool,
    /// When the commit is published, this item is unlocked, as by a
    /// concurrent edit.
    pub(crate) unlock_on_publish: Option<&'static str>,
    /// When the commit is published, KiCad stores this UUID on another net
    /// (`""` means no net).
    pub(crate) override_net_on_publish: Option<(&'static str, &'static str)>,
    /// When the commit is published, nudge this item's geometry by 1 nm.
    pub(crate) nudge_on_publish: Option<&'static str>,
    /// When the second (restoration) commit opens, nudge this item by 1 nm.
    pub(crate) nudge_on_restore_commit: Option<&'static str>,
    /// KiCad answers post-commit `GetItemsById` with no payload.
    pub(crate) fail_post_commit_readback: bool,
    /// KiCad answers the drop of a refused commit without an `EndCommitResponse`,
    /// so the client cannot tell whether the batch was dropped.
    pub(crate) unanswered_drop: bool,
    pub(crate) busy_drop: bool,
    /// Delay the first `UpdateItems` reply so a concurrent caller can overlap
    /// the open commit window.
    pub(crate) delay_first_update_ms: u64,
    staged_uuids: Vec<String>,
    pub(crate) published_batches: Vec<Vec<String>>,
}

impl State {
    pub(crate) fn set_lock(&mut self, uuid: &str, lock: LockedState) {
        let item = self.items.get_mut(uuid).unwrap();
        *item = item.with_locked(lock);
    }
}

fn net(name: &str) -> Option<Net> {
    Some(Net {
        name: name.into(),
        ..Default::default()
    })
}

fn id(value: &str) -> Option<Kiid> {
    Some(Kiid {
        value: value.into(),
    })
}

fn point(x_mm: i64, y_mm: i64) -> Option<Vector2> {
    Some(Vector2 {
        x_nm: x_mm * 1_000_000,
        y_nm: y_mm * 1_000_000,
    })
}

fn width() -> Option<Distance> {
    Some(Distance { value_nm: 250_000 })
}

/// The via KiCad 10.0.8 sent for the fixture board (0.6 mm, 0.3 mm drill,
/// through, at (105, 50) on GND), with its UUID and lock state replaced.
pub(crate) fn captured_via(uuid: &str, locked: LockedState) -> Via {
    let captured = commands::GetItemsResponse::decode(CAPTURE).unwrap();
    let any = captured
        .items
        .iter()
        .find(|item| any_type_name(item) == VIA)
        .unwrap();
    let mut via = Via::decode(any.value.as_slice()).unwrap();
    assert_eq!(via.net.as_ref().unwrap().name, "GND");
    via.id = id(uuid);
    via.locked = locked as i32;
    via
}

/// The via `BOARD` holds with teardrop settings.
pub(crate) const TEARDROP_VIA: &str = "db24f42e-63bc-4e53-a1a7-509928ef3cd6";

/// [`BOARD`] with [`TEARDROP_VIA`] free and without teardrop settings.
pub(crate) fn board_with_a_free_via() -> String {
    let id = BOARD.find(&format!("(uuid \"{TEARDROP_VIA}\")")).unwrap();
    let start = BOARD[..id].rfind("\n\t\t(teardrops\n").unwrap();
    let end = start + BOARD[start..].find("\n\t\t)").unwrap() + "\n\t\t)".len();
    format!("{}\n\t\t(free yes){}", &BOARD[..start], &BOARD[end..])
}

/// [`TEARDROP_VIA`] as KiCad before 10.0.7 sends it, without its settings
/// (#2111).
pub(crate) fn teardrop_via_before_10_0_7() -> Via {
    Via {
        teardrop: None,
        ..captured_via(TEARDROP_VIA, LockedState::LsUnlocked)
    }
}

/// Two GND tracks, a ROW1 track, a ROW1 arc, a GND via (KiCad's) and a ROW1
/// via, all unlocked except the ROW1 via.
pub(crate) fn fixture() -> State {
    let mut state = State::default();
    let unlocked = LockedState::LsUnlocked as i32;
    let items = [
        Item::Track(Track {
            id: id(GND_TRACK_1),
            start: point(100, 50),
            end: point(105, 50),
            width: width(),
            layer: BoardLayer::BlFCu as i32,
            locked: unlocked,
            net: net("GND"),
            ..Default::default()
        }),
        Item::Track(Track {
            id: id(GND_TRACK_2),
            start: point(105, 50),
            end: point(105, 55),
            width: width(),
            layer: BoardLayer::BlBCu as i32,
            locked: unlocked,
            net: net("GND"),
            ..Default::default()
        }),
        Item::Track(Track {
            id: id(ROW1_TRACK),
            start: point(30, 10),
            end: point(40, 10),
            width: width(),
            layer: BoardLayer::BlFCu as i32,
            locked: unlocked,
            net: net("ROW1"),
            ..Default::default()
        }),
        Item::Arc(Arc {
            id: id(ROW1_ARC),
            start: point(40, 10),
            mid: point(45, 12),
            end: point(50, 10),
            width: width(),
            layer: BoardLayer::BlFCu as i32,
            locked: unlocked,
            net: net("ROW1"),
            ..Default::default()
        }),
        Item::Via(Box::new(captured_via(GND_VIA, LockedState::LsUnlocked))),
        Item::Via(Box::new(Via {
            id: id(ROW1_VIA),
            position: point(50, 10),
            locked: LockedState::LsLocked as i32,
            net: net("ROW1"),
            ..Default::default()
        })),
    ];
    for item in items {
        state.items.insert(item.id().unwrap().to_string(), item);
    }
    state.nets = vec![
        Net {
            code: Some(NetCode { value: 0 }),
            name: String::new(),
        },
        Net {
            code: Some(NetCode { value: 1 }),
            name: "GND".into(),
        },
        Net {
            code: Some(NetCode { value: 2 }),
            name: "ROW1".into(),
        },
        Net {
            code: Some(NetCode { value: 3 }),
            name: "VCC".into(),
        },
    ];
    state
}

/// Moves `item` by a nanometre in x: its end, or a via's position.
pub(crate) fn nudge(item: &mut Item) {
    let at = match item {
        Item::Track(track) => &mut track.end,
        Item::Arc(arc) => &mut arc.end,
        Item::Via(via) => &mut via.position,
    };
    at.as_mut().unwrap().x_nm += 1;
}

/// A `GetItemsResponse` whose header names `document`, if one is given.
fn items_response_naming(
    document: Option<DocumentSpecifier>,
    items: Vec<prost_types::Any>,
) -> prost_types::Any {
    pack_any(
        &commands::GetItemsResponse {
            header: document.map(|document| ItemHeader {
                document: Some(document),
                ..Default::default()
            }),
            status: ItemRequestStatus::IrsOk as i32,
            items,
        },
        "kiapi.common.commands.GetItemsResponse",
    )
}

fn kind_of(item: &Item) -> Kot {
    match item {
        Item::Track(_) => Kot::KotPcbTrace,
        Item::Arc(_) => Kot::KotPcbArc,
        Item::Via(_) => Kot::KotPcbVia,
    }
}

/// The fixture board with a digest of the double's items and generation in
/// one more node, so the text changes with them and still parses as a
/// `kicad_pcb` document, as the checked commit's recovery snapshot requires.
fn board_text(state: &State) -> String {
    let digest = encode_hex(&Sha256::digest(format!(
        "{:?}/{}",
        state.items, state.generation
    )));
    let body = BOARD.trim_end().strip_suffix(')').unwrap();
    let area = stitching_area(&state.generated);
    format!("{body}{area}\t(copperpour_test_state \"{digest}\")\n)\n")
}

pub(crate) const STITCHING_AREA: &str = "a0000000-0000-4000-8000-0000000000aa";

/// The board text of a stitching area that generated `vias`, cut down to what
/// the guard reads of KiCad 11's block; empty without a via, as on KiCad 10.
pub(crate) fn stitching_area(vias: &[&str]) -> String {
    if vias.is_empty() {
        return String::new();
    }
    let members = vias.join("\" \"");
    format!(
        "\t(generated\n\t\t(uuid \"{STITCHING_AREA}\")\n\t\t(type via_stitch)\n\t\t\
         (members \"{members}\")\n\t)\n"
    )
}

/// `body` refuses a change to the generated `via` and names its area.
pub(crate) fn assert_generated_refused(body: &Value, via: &str) {
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let reason = body["error"]["reasons"][0].as_str().unwrap();
    assert!(
        reason.contains(via) && reason.contains(STITCHING_AREA),
        "{body}"
    );
}

fn answer(
    state: &mut State,
    document: &DocumentSpecifier,
    any: &prost_types::Any,
) -> Option<prost_types::Any> {
    let bytes = any.value.as_slice();
    match any.type_url.rsplit('.').next().unwrap() {
        "SaveDocumentToString" => Some(pack_any(
            &commands::SavedDocumentResponse {
                document: Some(
                    if (state.precommit.is_none() && state.other_board_text_first)
                        || (state.precommit.is_some() && state.other_board_text_inside)
                    {
                        board_document("/elsewhere/different.kicad_pcb")
                    } else {
                        document.clone()
                    },
                ),
                contents: {
                    let text = board_text(state);
                    if state.freeze_text {
                        state.frozen_text.get_or_insert(text).clone()
                    } else {
                        text
                    }
                },
            },
            "kiapi.common.commands.SavedDocumentResponse",
        )),
        "GetNets" if state.untyped_nets => None,
        "GetNets" => Some(pack_any(
            &board_commands::NetsResponse {
                nets: state.nets.clone(),
            },
            "kiapi.board.commands.NetsResponse",
        )),
        "GetItems" if state.untyped_inventory => None,
        "GetItems" => {
            let request = commands::GetItems::decode(bytes).unwrap();
            let groups = request.types.contains(&(Kot::KotPcbGroup as i32));
            if groups && state.untyped_groups {
                return None;
            }
            let groups = state.groups.iter().filter(|_| groups);
            let items = state
                .items
                .values()
                .filter(|item| request.types.contains(&(kind_of(item) as i32)))
                .map(Item::pack)
                .chain(groups.map(|group| pack_any(group, "kiapi.board.types.Group")))
                .collect();
            Some(items_response_naming(
                state
                    .other_board_inventory
                    .then(|| board_document("/elsewhere/different.kicad_pcb")),
                items,
            ))
        }
        "GetItemsById"
            if state.precommit.is_none()
                && state.commits > 0
                && state.fail_post_commit_readback =>
        {
            None
        }
        "GetItemsById" => {
            let request = commands::GetItemsById::decode(bytes).unwrap();
            let items = request
                .items
                .iter()
                .filter_map(|id| state.items.get(&id.value))
                .chain(state.extra_by_id.map(|uuid| &state.items[uuid]))
                .map(|item| {
                    if !state.idless_by_id {
                        return item.pack();
                    }
                    let mut item = item.clone();
                    match &mut item {
                        Item::Track(track) => track.id = None,
                        Item::Arc(arc) => arc.id = None,
                        Item::Via(via) => via.id = None,
                    }
                    item.pack()
                })
                .collect();
            Some(items_response_naming(
                state
                    .other_board_by_id
                    .then(|| board_document("/elsewhere/different.kicad_pcb")),
                items,
            ))
        }
        "BeginCommit" => {
            state.commits += 1;
            if state.race {
                state.generation += 1;
            }
            state.precommit = Some(state.items.clone());
            state.staged_uuids.clear();
            if let Some(uuid) = state.hidden_race {
                nudge(state.items.get_mut(uuid).unwrap());
            }
            if let Some(uuid) = state.lock_on_commit {
                state.set_lock(uuid, LockedState::LsLocked);
            }
            if let Some(uuid) = state.vanish_on_commit {
                state.items.remove(uuid);
            }
            if let Some((name, code)) = state.change_net_on_commit.take() {
                if code == 0 {
                    state.nets.retain(|n| n.name != name);
                } else if let Some(entry) = state.nets.iter_mut().find(|n| n.name == name) {
                    entry.code = Some(NetCode { value: code });
                }
            }
            if state.commits == 2
                && let Some(uuid) = state.nudge_on_restore_commit.take()
            {
                nudge(state.items.get_mut(uuid).unwrap());
            }
            if state.untyped_begin {
                return None;
            }
            Some(pack_any(
                &commands::BeginCommitResponse {
                    id: id("routing-items"),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ))
        }
        "UpdateItems" => {
            let request = commands::UpdateItems::decode(bytes).unwrap();
            assert_eq!(
                request.header.and_then(|header| header.document).as_ref(),
                Some(document),
                "UpdateItems names another board"
            );
            state.updates += 1;
            let mut updated_items = Vec::new();
            let refused = state.refuse
                || state.refuse_but_apply
                || state.fail_nth_update == Some(state.updates);
            let ignored = state.ignore || state.ignore_nth_update == Some(state.updates);
            for item in &request.items {
                let mut decoded = Item::decode(item).unwrap().unwrap();
                let uuid = decoded.id().unwrap().to_string();
                if (!refused && !ignored) || state.refuse_but_apply {
                    if state.strip_net_code_on_update {
                        let name = decoded.net().to_string();
                        decoded = decoded.with_net(net(&name));
                    }
                    state.staged_uuids.push(uuid.clone());
                    state.items.insert(uuid, decoded);
                }
                updated_items.push(commands::ItemUpdateResult {
                    status: Some(commands::ItemStatus {
                        code: if refused {
                            commands::ItemStatusCode::IscInvalidData
                        } else {
                            commands::ItemStatusCode::IscOk
                        } as i32,
                        error_message: if refused {
                            "injected refusal".into()
                        } else {
                            String::new()
                        },
                    }),
                    item: Some(item.clone()),
                });
            }
            let delay_ms = std::mem::take(&mut state.delay_first_update_ms);
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            Some(pack_any(
                &commands::UpdateItemsResponse {
                    status: ItemRequestStatus::IrsOk as i32,
                    updated_items,
                    ..Default::default()
                },
                "kiapi.common.commands.UpdateItemsResponse",
            ))
        }
        "DeleteItems" => {
            let request = commands::DeleteItems::decode(bytes).unwrap();
            state.deletes += 1;
            let mut deleted_items = Vec::new();
            let refused = state.refuse || state.refuse_but_apply;
            for id in &request.item_ids {
                if (!state.refuse && !state.ignore) || state.refuse_but_apply {
                    state.items.remove(&id.value);
                }
                deleted_items.push(commands::ItemDeletionResult {
                    id: Some(id.clone()),
                    status: if refused {
                        commands::ItemDeletionStatus::IdsImmutable
                    } else {
                        commands::ItemDeletionStatus::IdsOk
                    } as i32,
                });
            }
            Some(pack_any(
                &commands::DeleteItemsResponse {
                    status: ItemRequestStatus::IrsOk as i32,
                    deleted_items,
                    ..Default::default()
                },
                "kiapi.common.commands.DeleteItemsResponse",
            ))
        }
        "EndCommit" => {
            let request = commands::EndCommit::decode(bytes).unwrap();
            // `intercept` has already refused an end
            // without an open commit, and counted a drop.
            let is_drop = request.action == commands::CommitAction::CmaDrop as i32;
            if is_drop {
                state.drops += 1;
            }
            let precommit = state.precommit.take().unwrap();
            let staged = std::mem::take(&mut state.staged_uuids);
            if is_drop {
                if !state.refuse_but_apply {
                    state.items = precommit;
                }
                if state.unanswered_drop {
                    return None;
                }
            } else {
                state.published_batches.push(staged);
                if let Some(uuid) = state.unlock_on_publish.take() {
                    let item = state.items[uuid].with_locked(LockedState::LsUnlocked);
                    state.items.insert(uuid.into(), item);
                }
                if let Some((uuid, net_name)) = state.override_net_on_publish.take() {
                    let replacement = (!net_name.is_empty()).then(|| Net {
                        code: None,
                        name: net_name.into(),
                    });
                    let item = state.items[uuid].with_net(replacement);
                    state.items.insert(uuid.into(), item);
                }
                if let Some(uuid) = state.nudge_on_publish.take() {
                    nudge(state.items.get_mut(uuid).unwrap());
                }
                if state.untyped_publish {
                    return None;
                }
            }
            Some(pack_any(
                &commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            ))
        }
        _ => None,
    }
}

/// What the double sends before `answer` sees a request: a refusal of an
/// `EndCommit` with no commit open (counting a drop, so a stray one is never
/// missed), and the status-less replies of `lost_first_read`,
/// `lost_selection_read` and `lost_read_in_commit`.
fn intercept(state: &mut State, any: &prost_types::Any) -> Option<ApiResponse> {
    state.requests += 1;
    let open = state.precommit.is_some();
    match any.type_url.rsplit('.').next().unwrap() {
        "EndCommit" if std::mem::take(&mut state.busy_drop) => Some(busy_reply()),
        "BeginCommit" if open => Some(ApiResponse {
            status: Some(ApiResponseStatus {
                status: ApiStatusCode::AsBadRequest as i32,
                error_message: "commit already in progress".into(),
            }),
            header: None,
            message: None,
        }),
        "EndCommit" if !open => {
            let request = commands::EndCommit::decode(any.value.as_slice()).unwrap();
            if request.action == commands::CommitAction::CmaDrop as i32 {
                state.drops += 1;
            }
            Some(ApiResponse {
                status: Some(ApiResponseStatus {
                    status: ApiStatusCode::AsBadRequest as i32,
                    error_message: "no commit is open".into(),
                }),
                header: None,
                message: None,
            })
        }
        "GetItems" | "GetItemsById" if !open && state.lost_selection_read => Some(ApiResponse {
            status: None,
            header: None,
            message: None,
        }),
        "GetNets" if !open && state.lost_nets_read => Some(ApiResponse {
            status: None,
            header: None,
            message: None,
        }),
        "GetNets" if open && state.lost_nets_in_commit => Some(ApiResponse {
            status: None,
            header: None,
            message: None,
        }),
        "SaveDocumentToString" if !open && state.lost_first_read => Some(ApiResponse {
            status: None,
            header: None,
            message: None,
        }),
        "SaveDocumentToString" if open && state.lost_read_in_commit => Some(ApiResponse {
            status: None,
            header: None,
            message: None,
        }),
        _ => None,
    }
}

pub(crate) fn busy_reply() -> ApiResponse {
    ApiResponse {
        status: Some(ApiResponseStatus {
            status: ApiStatusCode::AsBusy as i32,
            error_message: "busy".into(),
        }),
        ..Default::default()
    }
}

pub(crate) fn leave_busy_drop(server: &MockIpcServer, board: &std::path::Path) {
    let client = KiCadIpcClient::new(server.address());
    client.find_open_board(board).unwrap();
    let error = client
        .run_commit::<()>("previous", |_| anyhow::bail!("refused"))
        .unwrap_err();
    assert!(
        error.is::<IpcOutcomeUnknown>() && error.to_string().contains("AS_BUSY"),
        "{error:#}"
    );
}

pub(crate) struct Scene {
    _dir: tempfile::TempDir,
    pub(crate) path: std::path::PathBuf,
    pub(crate) state: Shared<Mutex<State>>,
    pub(crate) _server: MockIpcServer,
    pub(crate) handler: McpHandler,
}

impl Scene {
    pub(crate) async fn new(state: State) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("teardrops_kicad10.kicad_pcb");
        std::fs::write(&path, BOARD).unwrap();
        let document = board_document(path.to_str().unwrap());
        let state = Shared::new(Mutex::new(state));
        let held = state.clone();
        let counted = state.clone();
        let server = spawn_kicad_holding_board_with_reply_override(
            &path,
            Vec::new(),
            move |any| intercept(&mut counted.lock().unwrap(), any),
            move |any| answer(&mut held.lock().unwrap(), &document, any),
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().into(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            _dir: dir,
            path,
            state,
            _server: server,
            handler,
        }
    }

    /// `name` through the served `tools/call`: whether it is an error, and its body.
    pub(crate) async fn call(&self, name: &str, mut args: Value) -> (bool, Value) {
        if args.get("board").is_none() {
            args["board"] = json!(self.path);
        }
        let response = self
            .handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 1,
            "method": "tools/call", "params": {"name": name, "arguments": args}}))
            .await
            .unwrap();
        let result = response.result.unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        (
            result["isError"] == true,
            serde_json::from_str(text).unwrap(),
        )
    }

    /// `name` writes a via this KiCad cannot keep free, and its dry run and
    /// its apply name it (#2149).
    pub(crate) async fn names_the_free_via_it_resets(name: &str, mut args: Value) {
        let mut state = fixture();
        let via = Item::Via(Box::new(teardrop_via_before_10_0_7()));
        state.items.insert(TEARDROP_VIA.into(), via);
        state.freeze_text = true;
        state.frozen_text = Some(board_with_a_free_via());
        let scene = Self::new(state).await;
        args["uuids"] = json!([TEARDROP_VIA]);
        let (error, planned) = scene.call(name, args.clone()).await;
        assert!(!error, "{planned}");
        args["dry_run"] = json!(false);
        args["expected_plan_revision"] = planned["plan_revision"].clone();
        let (error, applied) = scene.call(name, args).await;
        assert!(!error, "{applied}");
        for body in [planned, applied] {
            let named = body["not_carried"][0].as_str().unwrap_or_default();
            assert!(named.contains("free setting"), "{body}");
            assert!(named.contains(TEARDROP_VIA), "{body}");
        }
    }

    /// `name`'s dry run refuses to write a via whose teardrop settings this
    /// KiCad would erase.
    pub(crate) async fn refuses_to_erase_teardrops(name: &str, mut args: Value) {
        let mut state = fixture();
        let via = Item::Via(Box::new(teardrop_via_before_10_0_7()));
        state.items.insert(TEARDROP_VIA.into(), via);
        let scene = Self::new(state).await;
        args["uuids"] = json!([TEARDROP_VIA]);
        let (error, body) = scene.call(name, args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        let reason = body["error"]["reasons"][0].as_str().unwrap();
        assert!(reason.contains(TEARDROP_VIA), "{body}");
        assert_eq!(scene.state.lock().unwrap().commits, 0);
    }

    /// `name` refuses the via a stitching area generated when `uuids` names
    /// it, and leaves it out of a selection by net, in the commit too.
    pub(crate) async fn keeps_generated_vias(name: &str, args: Value) {
        let mut state = fixture();
        state.generated = vec![GND_VIA];
        let via = state.items[GND_VIA].clone();
        let scene = Self::new(state).await;
        let mut named = args.clone();
        named["uuids"] = json!([GND_VIA]);
        let (error, body) = scene.call(name, named).await;
        assert!(error, "{body}");
        assert_generated_refused(&body, GND_VIA);
        let mut by_net = args;
        by_net["nets"] = json!(["GND"]);
        let (plan, error, done) = scene.plan_and_apply(name, by_net).await;
        assert!(!error, "{done}");
        assert_eq!(plan["generated_vias_left_out"], 1, "{plan}");
        assert_eq!(done["changed_count"], 2, "{done}");
        assert_eq!(scene.state.lock().unwrap().items[GND_VIA], via);
    }

    /// A dry run of `args`, then its apply with the returned revision.
    pub(crate) async fn plan_and_apply(&self, name: &str, args: Value) -> (Value, bool, Value) {
        let (error, plan) = self.call(name, args.clone()).await;
        assert!(!error, "{plan}");
        let mut apply = args;
        apply["dry_run"] = json!(false);
        apply["expected_plan_revision"] = plan["plan_revision"].clone();
        let (error, done) = self.call(name, apply).await;
        (plan, error, done)
    }

    pub(crate) fn items(&self) -> BTreeMap<String, Item> {
        self.state.lock().unwrap().items.clone()
    }

    pub(crate) fn writes(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.updates, state.deletes)
    }

    pub(crate) fn locked(&self, uuid: &str) -> bool {
        self.state.lock().unwrap().items[uuid].locked() == LockedState::LsLocked as i32
    }

    pub(crate) fn item_net(&self, uuid: &str) -> String {
        self.state.lock().unwrap().items[uuid].net().to_string()
    }
}

#[tokio::test]
async fn staged_routing_cannot_prove_an_apply_is_unchanged() {
    let mut state = fixture();
    state.busy_drop = true;
    let before = state.items.clone();
    let mut via = before[GND_VIA].clone();
    let Item::Via(moved) = &mut via else {
        unreachable!()
    };
    moved.position = point(20, 30);
    let locked = before[GND_TRACK_1].with_locked(LockedState::LsLocked);
    let renetted = before[GND_TRACK_2].with_net(net("VCC"));
    let scene = Scene::new(state).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    let client = KiCadIpcClient::new(scene._server.address());
    client.find_open_board(&scene.path).unwrap();
    let error = client
        .run_commit::<()>("previous", |c| {
            c.update_items(vec![via.pack(), locked.pack(), renetted.pack()])?;
            c.delete_items(vec![ROW1_TRACK.into(), ROW1_ARC.into()])?;
            anyhow::bail!("operation refused")
        })
        .unwrap_err();
    assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
    for (tool, args, targets) in [
        (
            "set_via_positions",
            json!({"placements":[{"uuid":GND_VIA,"x":20,"y":30}]}),
            json!([GND_VIA]),
        ),
        (
            "set_routing_lock",
            json!({"locked":true,"uuids":[GND_TRACK_1]}),
            json!([GND_TRACK_1]),
        ),
        (
            "delete_routing",
            json!({"nets":["ROW1"],"item_types":["track","arc"]}),
            json!([]),
        ),
        (
            "set_routing_net",
            json!({"net":"VCC","uuids":[GND_TRACK_2]}),
            json!([GND_TRACK_2]),
        ),
    ] {
        let (_, failed, body) = scene.plan_and_apply(tool, args).await;
        assert!(failed, "{tool}: {body}");
        assert_eq!(body["uuids"], targets, "{tool}: {body}");
        assert!(body["message"].as_str().unwrap().contains("staged changes"));
        assert_eq!(
            body["error"]["kind"], "ipc_outcome_unknown",
            "{tool}: {body}"
        );
        assert_eq!(body["outcome"]["status"], "uncertain");
        assert_eq!(body["outcome"]["retry"]["safe"], false);
    }
    assert!(reporter.captured().is_empty());
    client.run_commit("cleanup", |_| Ok(())).unwrap();
    assert_eq!(scene.items(), before);
    assert_eq!(scene.writes(), (1, 1));
    assert_eq!(scene.state.lock().unwrap().drops, 1);
}

#[tokio::test]
async fn cleanup_blocks_routing_plans_read_before_the_drop_without_a_new_report() {
    for (tool, args, uuid) in [
        (
            "set_routing_lock",
            json!({"locked": true, "uuids":[GND_TRACK_1]}),
            GND_TRACK_1,
        ),
        (
            "delete_routing",
            json!({"uuids":[GND_TRACK_1]}),
            GND_TRACK_1,
        ),
        (
            "set_routing_net",
            json!({"net": "VCC", "uuids":[GND_TRACK_1]}),
            GND_TRACK_1,
        ),
        (
            "set_via_positions",
            json!({"uuids":[GND_VIA], "offset":{"x":1,"y":0}}),
            GND_VIA,
        ),
    ] {
        let mut state = fixture();
        state.busy_drop = true;
        let scene = Scene::new(state).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        leave_busy_drop(&scene._server, &scene.path);
        let (_, error, body) = scene.plan_and_apply(tool, args).await;
        assert!(error, "{tool}: {body}");
        assert_eq!(
            body["error"]["kind"], "ipc_outcome_unknown",
            "{tool}: {body}"
        );
        assert!(
            body["message"].as_str().unwrap().contains("staged changes"),
            "{body}"
        );
        assert_eq!(body["uuids"], json!([uuid]));
        assert_eq!(body["outcome"]["status"], "uncertain");
        assert_eq!(body["outcome"]["retry"]["safe"], false);
        assert!(reporter.captured().is_empty());
        assert_eq!(scene.writes(), (0, 0));
        let state = scene.state.lock().unwrap();
        assert_eq!((state.commits, state.drops), (1, 1));
    }
}

/// A selection by UUID names every UUID that is not routing of the requested
/// kinds, and a net selection keeps only that net.
#[tokio::test]
async fn the_selection_names_what_it_cannot_select() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true,
                "uuids": [GND_TRACK_1, "10000000-0000-4000-8000-999999999999"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!([
            "UUIDs [10000000-0000-4000-8000-999999999999] are not tracks, arcs or vias on the board"
        ])
    );

    let (error, body) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true, "item_types": ["via"], "uuids": [GND_TRACK_1, GND_VIA]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!([format!(
            "UUIDs [{GND_TRACK_1}] are not of the requested item_types"
        )])
    );
    assert_eq!(scene.writes(), (0, 0));

    let (error, plan) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true, "nets": ["GND"], "item_types": ["track"]}),
        )
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_uuids"], json!([GND_TRACK_1, GND_TRACK_2]));

    // KiCad writes UUIDs in lowercase; one given in capitals is the same item.
    let (error, plan) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true, "uuids": [GND_TRACK_1.to_uppercase()]}),
        )
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_uuids"], json!([GND_TRACK_1]));
}

/// Exactly one of `uuids`, `nets` and `all` is required, `all` must be true,
/// and each tool's arguments are checked before KiCad is asked anything.
#[tokio::test]
async fn malformed_selections_are_refused_before_kicad_is_asked() {
    let scene = Scene::new(fixture()).await;
    let requests = scene.state.lock().unwrap().requests;
    for (tool, args) in [
        ("set_routing_lock", json!({"locked": true})),
        (
            "set_routing_lock",
            json!({"locked": true, "all": true, "nets": ["GND"]}),
        ),
        ("set_routing_lock", json!({"locked": true, "all": false})),
        ("set_routing_lock", json!({"all": true})),
        (
            "set_routing_lock",
            json!({"locked": true, "item_types": ["pad"], "all": true}),
        ),
        ("set_routing_lock", json!({"locked": true, "uuids": []})),
        (
            "set_routing_lock",
            json!({"locked": "yes", "nets": ["GND"]}),
        ),
        (
            "set_routing_lock",
            json!({"locked": true, "all": true, "colour": "red"}),
        ),
        ("delete_routing", json!({"uuids": []})),
        (
            "delete_routing",
            json!({"nets": ["GND"], "include_locked": "yes"}),
        ),
        ("delete_routing", json!({"all": true, "locked": true})),
        ("set_routing_net", json!({"all": true})),
        ("set_routing_net", json!({"net": "", "all": true})),
        ("set_routing_net", json!({"net": "   ", "all": true})),
        ("set_routing_net", json!({"net": "VCC"})),
        (
            "set_routing_net",
            json!({"net": "VCC", "nets": ["GND"], "include_locked": "yes"}),
        ),
        // Valid for the schema, refused by the handler's own check.
        (
            "set_routing_lock",
            json!({"locked": true, "all": true, "dry_run": false}),
        ),
        ("delete_routing", json!({"all": true, "dry_run": false})),
        (
            "set_routing_net",
            json!({"net": "VCC", "all": true, "dry_run": false}),
        ),
    ] {
        let (error, body) = scene.call(tool, args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{args}: {body}");
    }
    // The direct handler path refuses the same shapes itself.
    for (args, field) in [
        (json!({}), "uuids"),
        (json!({"nets": ["GND"], "uuids": [GND_VIA]}), "uuids"),
        (json!({"all": true, "uuids": [GND_VIA]}), "uuids"),
        (json!({"all": true, "nets": ["GND"]}), "uuids"),
        (
            json!({"all": true, "nets": ["GND"], "uuids": [GND_VIA]}),
            "uuids",
        ),
        (json!({"nets": ["GND", "GND"]}), "nets"),
        (json!({"uuids": [GND_VIA, GND_VIA.to_uppercase()]}), "uuids"),
        (json!({"nets": [" "]}), "nets[0]"),
        (json!({"all": false}), "all"),
        (json!({"all": true, "item_types": []}), "item_types"),
        (json!({"all": true, "item_types": ["pad"]}), "item_types"),
    ] {
        let refusal = parse_picked(&args).unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&refusal).as_deref(),
            Some("invalid_argument")
        );
        assert!(
            format!("{:?}", refusal.content).contains(&format!("'{field}'")),
            "{args}: {:?}",
            refusal.content
        );
    }
    let state = scene.state.lock().unwrap();
    assert_eq!(state.requests, requests, "a refused request asked KiCad");
    assert_eq!(state.commits, 0);
}

/// A `GetItems` reply without its `GetItemsResponse` is refused, not read as
/// a board without routing; a typed reply listing nothing is an empty board.
#[tokio::test]
async fn a_missing_inventory_reply_is_refused_not_read_as_empty() {
    let mut state = fixture();
    state.untyped_inventory = true;
    let scene = Scene::new(state).await;
    for args in [
        json!({"locked": true, "all": true}),
        json!({"locked": true, "nets": ["GND"]}),
    ] {
        let (error, body) = scene.call("set_routing_lock", args.clone()).await;
        assert!(error, "{args}: {body}");
        assert!(body.get("plan_revision").is_none(), "{args}: {body}");
        assert!(
            body.to_string().contains("no GetItems response payload"),
            "{args}: {body}"
        );
    }
    assert_eq!(scene.state.lock().unwrap().commits, 0);

    let empty = Scene::new(State::default()).await;
    let (error, plan) = empty
        .call("set_routing_lock", json!({"locked": true, "all": true}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 0, "{plan}");
}

/// A `GetItems` reply whose header names another board is refused before
/// anything is planned, for `all` and for `nets`, dry run or apply.
#[tokio::test]
async fn an_inventory_reply_naming_another_board_is_refused() {
    let mut state = fixture();
    state.other_board_inventory = true;
    let scene = Scene::new(state).await;
    for args in [
        json!({"locked": true, "all": true}),
        json!({"locked": false, "nets": ["GND"]}),
        json!({"locked": true, "nets": ["ROW1"], "dry_run": false,
               "expected_plan_revision": "0".repeat(64)}),
    ] {
        let (error, body) = scene.call("set_routing_lock", args.clone()).await;
        assert!(error, "{args}: {body}");
        assert!(body.get("plan_revision").is_none(), "{args}: {body}");
        assert!(body.get("changed_count").is_none(), "{args}: {body}");
        assert!(
            body.to_string()
                .contains("GetItems response names a different board"),
            "{args}: {body}"
        );
    }
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.updates, state.drops), (0, 0, 0));
}

/// A `GetItemsById` reply whose header names another board is refused before
/// anything is planned. KiCad shouldn't send one, so it is served as an
/// unexpected failure (`handler_error`), as for the `GetItems` case.
#[tokio::test]
async fn an_item_reply_naming_another_board_is_refused() {
    let mut state = fixture();
    state.other_board_by_id = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true, "uuids": [GND_TRACK_1, ROW1_TRACK]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(body.get("plan_revision").is_none(), "{body}");
    assert!(
        body.to_string()
            .contains("GetItemsById response names a different board"),
        "{body}"
    );
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// A `uuids` selection is exactly the requested items: an item KiCad returns
/// that nobody asked for refuses the request, naming it, before anything is
/// planned.
#[tokio::test]
async fn an_unrequested_item_in_a_uuid_reply_is_refused() {
    let mut state = fixture();
    state.extra_by_id = Some(ROW1_TRACK);
    let scene = Scene::new(state).await;
    let (error, body) = scene
        .call(
            "set_routing_lock",
            json!({"locked": true, "uuids": [GND_TRACK_1]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let text = body.to_string();
    assert!(text.contains("not requested"), "{body}");
    assert!(text.contains(ROW1_TRACK), "{body}");
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// A board text whose reply names another board is refused before anything
/// is planned. KiCad shouldn't send one, so it is served as an unexpected
/// failure (`handler_error`), as for the `GetItems` case.
#[tokio::test]
async fn a_board_text_naming_another_board_is_refused() {
    let mut state = fixture();
    state.other_board_text_first = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene
        .call("set_routing_lock", json!({"locked": true, "all": true}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(body.get("plan_revision").is_none(), "{body}");
    assert!(
        body.to_string()
            .contains("snapshot response names a different or missing document"),
        "{body}"
    );
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// A board KiCad does not hold open is wrong_document, and nothing is sent.
#[tokio::test]
async fn a_board_kicad_does_not_hold_is_refused() {
    let scene = Scene::new(fixture()).await;
    let other = scene.path.with_file_name("other.kicad_pcb");
    for (tool, args) in [
        ("set_routing_lock", json!({"locked": true, "all": true})),
        (
            "set_routing_lock",
            json!({"locked": false, "nets": ["GND"]}),
        ),
        (
            "delete_routing",
            json!({"all": true, "include_locked": true}),
        ),
        (
            "set_routing_net",
            json!({"net": "VCC", "all": true, "include_locked": true}),
        ),
    ] {
        let mut args = args;
        args["board"] = json!(other);
        let (error, body) = scene.call(tool, args).await;
        assert!(error, "{body}");
        assert_eq!(body["outcome"]["status"], "failed", "{body}");
        assert_eq!(body["error"]["kind"], "wrong_document", "{body}");
        assert_eq!(body["error"]["requested"], json!(other), "{body}");
    }
    assert_eq!(scene.writes(), (0, 0));
}

/// Expected refusals are typed and leave no issue capture; an
/// unconfirmed write stays reportable.
#[tokio::test]
async fn refusals_are_not_reported_and_an_uncertain_write_is() {
    let mut state = fixture();
    state.ignore = true;
    let scene = Scene::new(state).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    let refusals = [
        (
            "set_routing_lock",
            json!({"locked": true, "uuids": ["10000000-0000-4000-8000-999999999999"]}),
            "plan_blocked",
        ),
        (
            "set_routing_lock",
            json!({"locked": true, "item_types": ["via"], "uuids": [GND_TRACK_1]}),
            "plan_blocked",
        ),
        (
            "set_routing_lock",
            json!({"locked": true, "all": true, "dry_run": false}),
            "invalid_argument",
        ),
        (
            "set_routing_lock",
            json!({"locked": true, "all": true, "dry_run": false,
                "expected_plan_revision": "sha256:0"}),
            "stale_target",
        ),
        ("delete_routing", json!({"nets": ["ROW1"]}), "plan_blocked"),
        (
            "delete_routing",
            json!({"all": true, "include_locked": true, "dry_run": false,
                "expected_plan_revision": "sha256:0"}),
            "stale_target",
        ),
        (
            "set_routing_net",
            json!({"net": "NO_SUCH_NET", "nets": ["GND"]}),
            "invalid_argument",
        ),
        (
            "set_routing_net",
            json!({"net": "VCC", "nets": ["ROW1"]}),
            "plan_blocked",
        ),
        (
            "set_routing_net",
            json!({"net": "VCC", "all": true, "include_locked": true, "dry_run": false,
                "expected_plan_revision": "sha256:0"}),
            "stale_target",
        ),
    ];
    for (tool, args, kind) in refusals {
        let (error, body) = scene.call(tool, args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{args}: {body}");
        assert!(!body["message"].as_str().unwrap().is_empty(), "{body}");
        assert!(reporter.captured().is_empty(), "{tool} {args}");
    }

    let (_, error, body) = scene
        .plan_and_apply(
            "set_routing_lock",
            json!({"locked": true, "uuids": [GND_TRACK_1]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    let captured = reporter.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].tool, "set_routing_lock");
    assert_eq!(captured[0].error_kind, "mutation_outcome_uncertain");
}

/// `read_back` rejects unrequested items, duplicate UUIDs, and missing items.
#[tokio::test]
async fn read_back_rejects_unrequested_duplicate_and_missing_items() {
    let scene = Scene::new(fixture()).await;
    let client = KiCadIpcClient::new(scene._server.address());
    let doc = client.find_open_board(&scene.path).unwrap();

    scene.state.lock().unwrap().extra_by_id = Some(ROW1_TRACK);
    let err = read_back(&client, &doc, &[GND_TRACK_1.into()]).unwrap_err();
    assert!(err.to_string().contains("unrequested item"), "{err:#}");

    scene.state.lock().unwrap().extra_by_id = Some(GND_TRACK_1);
    let err = read_back(&client, &doc, &[GND_TRACK_1.into()]).unwrap_err();
    assert!(err.to_string().contains("duplicate UUID"), "{err:#}");

    scene.state.lock().unwrap().extra_by_id = None;
    let err = read_back(
        &client,
        &doc,
        &[
            GND_TRACK_1.into(),
            "10000000-0000-4000-8000-999999999999".into(),
        ],
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("missing from the readback"),
        "{err:#}"
    );
}
