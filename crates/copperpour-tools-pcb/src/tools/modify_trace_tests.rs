//! `modify_trace` changes the track in place, in one commit, and a refused
//! edit leaves it on the board (#366). It used to delete the track, then
//! create its replacement, so a refused create lost the track.
//!
//! KiCad gives connected copper the net of the pads it reaches when it
//! commits; copper it moves to another net, the segment or any other, is put
//! back in a second commit and the edit refused, unless it changed again
//! first. Each case gives the double, by hand, the nets KiCad would store at
//! each commit.
//!
//! Each case runs through served `tools/call` against a KiCad double holding
//! the six-layer board KiCad 10 saved (copper F.Cu, In1.Cu..In4.Cu, B.Cu; see
//! `tests/fixtures/six_layer_power_planes_kicad10.README.md`), with one B.Cu
//! track on it.

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use crate::test_support::MockIpcServer;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::{
    ItemStore, item_kiid, item_responder, spawn_kicad_holding_board_with_reply_override,
};
use crate::tools::pcb_routing::EXPECTED_ROUTING_REFILL_REMEDY;
use copperpour_ipc::builders::{any_is, distance, net, pack_any, vec2};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::proto::kiapi::board::types::{BoardLayer, Track};
use prost::Message;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

const TRACK: &str = "00000000-0000-0000-0000-000000000366";

/// The six-layer fixture's layers, as KiCad 10.0.6 lists them enabled.
const ENABLED: [BoardLayer; 7] = [
    BoardLayer::BlFCu,
    BoardLayer::BlIn1Cu,
    BoardLayer::BlIn2Cu,
    BoardLayer::BlIn3Cu,
    BoardLayer::BlIn4Cu,
    BoardLayer::BlBCu,
    BoardLayer::BlEdgeCuts,
];

/// How the double answers `UpdateItems`.
#[derive(Clone, Copy)]
enum Update {
    Apply,
    /// What KiCad answers for an item it will not take.
    Refuse,
    /// Report success but keep the track as it was.
    Ignore,
    /// Apply the first update and refuse the next, as `Refuse` does.
    RefuseSecond,
    /// Apply every update, but answer the second commit's end, a publish or a
    /// drop, with another message than KiCad's commit reply, so its outcome is
    /// unknown.
    MisansweredSecond,
}

struct Scene {
    _dir: tempfile::TempDir,
    board: String,
    _kicad: MockIpcServer,
    store: Arc<Mutex<ItemStore>>,
    /// The commit commands the double received, with an `EndCommit`'s action.
    commits: Arc<Mutex<Vec<String>>>,
    handler: McpHandler,
}

fn original_track() -> Track {
    Track {
        id: Some(kiapi::common::types::Kiid {
            value: TRACK.to_string(),
        }),
        start: Some(vec2(1.0, 1.0)),
        end: Some(vec2(4.0, 1.0)),
        width: Some(distance(0.2)),
        locked: kiapi::common::types::LockedState::LsLocked as i32,
        layer: BoardLayer::BlBCu as i32,
        net: Some(net("GND", 1)),
        parent: None,
        solder_mask: None,
    }
}

/// What the double does to its items at each `EndCommit` that commits,
/// standing in for KiCad's net propagation.
type Settle = fn(&mut ItemStore);

impl Scene {
    async fn new(update: Update) -> Self {
        Self::holding(update, Vec::new(), |_| {}).await
    }

    /// As [`Self::new`], with `more` on the board beside the track and
    /// `settle` run at each commit.
    async fn holding(update: Update, more: Vec<prost_types::Any>, settle: Settle) -> Self {
        Self::spawn(update, more, settle, |_| {}, false).await
    }

    /// As [`Self::holding`], with `between` run when the second commit
    /// begins, standing in for another call's commit landing just before it,
    /// and with every `GetItems` reply lost when `lose_reads`.
    async fn spawn(
        update: Update,
        more: Vec<prost_types::Any>,
        settle: Settle,
        between: Settle,
        lose_reads: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("six_layer.kicad_pcb");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"),
            &board,
        )
        .unwrap();
        let mut items = vec![pack_any(&original_track(), "kiapi.board.types.Track")];
        items.extend(more);
        let store = Arc::new(Mutex::new(ItemStore {
            items,
            ..ItemStore::default()
        }));
        let commits = Arc::new(Mutex::new(Vec::new()));
        let kicad = spawn_kicad_holding_board_with_reply_override(
            &board,
            Vec::new(),
            move |command| {
                // A reply without a status: KiCad's answer was lost.
                (lose_reads && command.type_url.ends_with(".GetItems")).then_some(
                    kiapi::common::ApiResponse {
                        status: None,
                        header: None,
                        message: None,
                    },
                )
            },
            item_responder(
                vec!["", "GND", "VCC"],
                store.clone(),
                |_| {},
                answer_what_the_store_does_not(update, commits.clone(), settle, between),
            ),
        );
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: kicad.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .expect("handler builds");
        Self {
            board: board.to_string_lossy().into_owned(),
            _dir: dir,
            _kicad: kicad,
            store,
            commits,
            handler,
        }
    }

    async fn call(&self, changes: Value) -> CallToolResult {
        let mut arguments = json!({
            "board": self.board, "uuid": TRACK, "net_name": "GND", "layer": "In4.Cu",
            "x1": 5.0, "y1": 5.0, "x2": 12.0, "y2": 5.0, "width": 0.3
        });
        for (key, value) in changes.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let response = self
            .handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 366, "method": "tools/call",
                "params": { "name": "modify_trace", "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        assert!(response.error.is_none(), "tool errors are MCP results");
        serde_json::from_value(response.result.expect("a result")).expect("an MCP result")
    }

    fn track(&self) -> Track {
        let store = self.store.lock().unwrap();
        assert_eq!(store.items.len(), 1, "the board holds one item");
        Track::decode(store.items[0].value.as_slice()).unwrap()
    }

    /// The item with KIID `id`, as the board holds it.
    fn item(&self, id: &str) -> prost_types::Any {
        let store = self.store.lock().unwrap();
        let mut found = store
            .items
            .iter()
            .filter(|item| item_kiid(item).as_deref() == Some(id));
        let item = found.next().expect("the board holds the item").clone();
        assert!(found.next().is_none(), "one item carries {id}");
        item
    }

    /// The commit commands, and whether any item was created, updated or
    /// deleted.
    fn writes(&self) -> (Vec<String>, usize, usize, usize) {
        let store = self.store.lock().unwrap();
        (
            self.commits.lock().unwrap().clone(),
            store.creates,
            store.updates,
            store.deletes,
        )
    }
}

/// A via the double's board text gives teardrop settings.
const TEARDROP_VIA: &str = "00000000-0000-0000-0000-000000002111";

/// The commands `spawn_kicad_holding_items` does not answer as KiCad 10.0.6
/// does, or at all; `None` leaves a command to the store.
fn answer_what_the_store_does_not(
    update: Update,
    commits: Arc<Mutex<Vec<String>>>,
    settle: Settle,
    between: Settle,
) -> impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static {
    use kiapi::common::commands as cmd;
    let ok = kiapi::common::types::ItemRequestStatus::IrsOk as i32;
    move |command, store| {
        let name = command.type_url.rsplit('.').next().unwrap();
        let bytes = command.value.as_slice();
        match name {
            "GetItemsById" => {
                let asked = cmd::GetItemsById::decode(bytes).unwrap();
                let items = store
                    .items
                    .iter()
                    .filter(|item| {
                        let id = item_kiid(item);
                        asked
                            .items
                            .iter()
                            .any(|asked| Some(&asked.value) == id.as_ref())
                    })
                    .map(|item| {
                        if !any_is(item, "kiapi.board.types.Track") {
                            return item.clone();
                        }
                        // KiCad 10.0.6 names a track's net without its code.
                        let mut track = Track::decode(item.value.as_slice()).unwrap();
                        if let Some(net) = track.net.as_mut() {
                            net.code = None;
                        }
                        pack_any(&track, "kiapi.board.types.Track")
                    })
                    .collect();
                Some(pack_any(
                    &cmd::GetItemsResponse {
                        header: None,
                        status: ok,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ))
            }
            "SaveDocumentToString" => Some(pack_any(
                &cmd::SavedDocumentResponse {
                    document: cmd::SaveDocumentToString::decode(bytes).unwrap().document,
                    contents: format!(
                        "(kicad_pcb (via (teardrops (enabled yes)) (uuid \"{TEARDROP_VIA}\")))"
                    ),
                },
                "kiapi.common.commands.SavedDocumentResponse",
            )),
            "GetBoardEnabledLayers" => Some(pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: 6,
                    layers: ENABLED.iter().map(|&l| l as i32).collect(),
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            )),
            "BeginCommit" => {
                let mut commits = commits.lock().unwrap();
                if commits.iter().any(|c| c == "BeginCommit") {
                    between(store);
                }
                commits.push(name.to_string());
                None
            }
            "EndCommit" => {
                let action = cmd::EndCommit::decode(bytes).unwrap().action();
                let mut commits = commits.lock().unwrap();
                commits.push(format!("EndCommit {}", action.as_str_name()));
                if action == cmd::CommitAction::CmaCommit {
                    settle(store);
                }
                let ends = commits
                    .iter()
                    .filter(|c| c.starts_with("EndCommit"))
                    .count();
                if matches!(update, Update::MisansweredSecond) && ends == 2 {
                    return Some(pack_any(
                        &cmd::GetItemsResponse {
                            header: None,
                            status: ok,
                            items: Vec::new(),
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ));
                }
                None
            }
            "UpdateItems" => {
                let code = match update {
                    Update::Apply | Update::MisansweredSecond => return None,
                    Update::RefuseSecond if store.updates == 0 => return None,
                    Update::Refuse | Update::RefuseSecond => cmd::ItemStatusCode::IscInvalidData,
                    Update::Ignore => cmd::ItemStatusCode::IscOk,
                };
                store.updates += 1;
                let request = cmd::UpdateItems::decode(bytes).unwrap();
                Some(pack_any(
                    &cmd::UpdateItemsResponse {
                        header: None,
                        status: ok,
                        updated_items: request
                            .items
                            .into_iter()
                            .map(|item| cmd::ItemUpdateResult {
                                status: Some(cmd::ItemStatus {
                                    code: code as i32,
                                    error_message: String::new(),
                                }),
                                item: Some(item),
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ))
            }
            _ => None,
        }
    }
}

use copperpour_tool_api::test_support::result_json as body;

#[tokio::test]
async fn modify_trace_updates_the_track_in_place_in_one_commit() {
    let scene = Scene::new(Update::Apply).await;

    let result = scene.call(json!({})).await;

    assert!(!result.is_error, "{:?}", result.content);
    assert_eq!(
        body(&result),
        json!({
            "modified_uuid": TRACK, "net": "GND", "layer": "In4.Cu", "width": 0.3,
            "from": { "x": 5.0, "y": 5.0 }, "to": { "x": 12.0, "y": 5.0 },
            "zone_refill": { "remedy": EXPECTED_ROUTING_REFILL_REMEDY }
        })
    );
    assert_eq!(
        scene.writes(),
        (
            vec!["BeginCommit".into(), "EndCommit CMA_COMMIT".into()],
            0,
            1,
            0
        )
    );
    let after = scene.track();
    assert_eq!(after.id, original_track().id, "the track keeps its UUID");
    assert_eq!(after.layer, BoardLayer::BlIn4Cu as i32);
    assert_eq!(after.start, Some(vec2(5.0, 5.0)));
    assert_eq!(after.end, Some(vec2(12.0, 5.0)));
    assert_eq!(after.width, Some(distance(0.3)));
    assert_eq!(after.net, Some(net("GND", 1)));
    assert_eq!(
        after.locked,
        original_track().locked,
        "untouched fields stay"
    );
}

/// The empty name is KiCad's unconnected net, code 0.
#[tokio::test]
async fn modify_trace_can_move_a_track_to_no_net() {
    let scene = Scene::new(Update::Apply).await;

    let result = scene.call(json!({ "net_name": "" })).await;

    assert!(!result.is_error, "{:?}", result.content);
    assert_eq!(scene.track().net, Some(net("", 0)));
}

/// What the issue lists as failing after the delete: a copper layer the board
/// does not have, a net it does not have, and a UUID that is no track; and a
/// width KiCad would store as a degenerate track. Each is refused before
/// KiCad is asked to change anything.
#[tokio::test]
async fn modify_trace_refuses_before_changing_the_board() {
    let cases = [
        (
            json!({ "layer": "In5.Cu" }),
            "invalid_argument",
            Some("layer"),
        ),
        (
            json!({ "layer": "In30.Cu" }),
            "invalid_argument",
            Some("layer"),
        ),
        (
            json!({ "net_name": "NOPE" }),
            "invalid_argument",
            Some("net_name"),
        ),
        (json!({ "width": 0.0 }), "invalid_argument", Some("width")),
        (json!({ "width": -0.2 }), "invalid_argument", Some("width")),
        (
            json!({ "uuid": "00000000-0000-0000-0000-000000000000" }),
            "stale_target",
            None,
        ),
    ];
    for (changes, kind, field) in cases {
        let scene = Scene::new(Update::Apply).await;

        let result = scene.call(changes.clone()).await;

        let case = changes.to_string();
        assert!(result.is_error, "{case}: {:?}", result.content);
        let answer = body(&result);
        assert!(answer.get("zone_refill").is_none(), "{case}: {answer}");
        let error = &answer["error"];
        assert_eq!(error["kind"], kind, "{case}: {error}");
        if let Some(field) = field {
            assert_eq!(error["field"], field, "{case}");
        }
        // A refusal on what the board holds says the board is unchanged; a
        // bad `width` is refused before KiCad is asked anything.
        let message = answer["message"].as_str().unwrap();
        if field != Some("width") {
            assert!(message.contains("unchanged"), "{case}: {message}");
        }
        assert_eq!(scene.writes(), (Vec::new(), 0, 0, 0), "{case}");
        assert_eq!(scene.track(), original_track(), "{case}");
    }
}

/// KiCad refuses the update itself: the commit is dropped and the track,
/// which was never deleted, is still there.
#[tokio::test]
async fn a_refused_update_drops_the_commit_and_keeps_the_track() {
    let scene = Scene::new(Update::Refuse).await;

    let result = scene.call(json!({})).await;

    assert!(result.is_error, "{:?}", result.content);
    assert!(
        format!("{:?}", result.content).contains("ISC_INVALID_DATA"),
        "{:?}",
        result.content
    );
    assert_eq!(
        scene.writes(),
        (
            vec!["BeginCommit".into(), "EndCommit CMA_DROP".into()],
            0,
            1,
            0
        )
    );
    assert_eq!(scene.track(), original_track());
}

/// KiCad accepts the update, but the track reads back unchanged. The saved
/// board was never touched, so this is a live outcome, not a file one.
#[tokio::test]
async fn an_update_that_does_not_read_back_is_uncertain() {
    let scene = Scene::new(Update::Ignore).await;

    let result = scene.call(json!({})).await;

    assert!(result.is_error, "{:?}", result.content);
    let answer = body(&result);
    assert!(answer.get("zone_refill").is_none(), "{answer}");
    let error = &answer["error"];
    assert_eq!(error["kind"], "ipc_outcome_unknown", "{error}");
    assert_eq!(error["retry_safe"], false);
    let reason = error["reason"].as_str().unwrap();
    assert!(
        reason.contains("committed the modify_trace update") && reason.contains(TRACK),
        "{reason}"
    );
}

/// A GND track joined to the edited one at (4, 1): the rest of its run.
const RUN: &str = "00000000-0000-0000-0000-0000000000a1";
/// A via at (0, 1), where the edits below take the track's start.
const VIA: &str = "00000000-0000-0000-0000-0000000000a2";

fn run_track() -> Track {
    Track {
        id: Some(kiapi::common::types::Kiid {
            value: RUN.to_string(),
        }),
        start: Some(vec2(4.0, 1.0)),
        end: Some(vec2(8.0, 1.0)),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        ..original_track()
    }
}

fn vcc_via() -> kiapi::board::types::Via {
    let mut via = copperpour_ipc::builders::build_via("VCC", 2, 0.0, 1.0, 0.3, 0.6);
    via.id = Some(kiapi::common::types::Kiid {
        value: VIA.to_string(),
    });
    via
}

/// The edit that lengthens the track west, from (1, 1) to (0, 1).
fn to_the_west() -> Value {
    json!({ "layer": "B.Cu", "x1": 0.0, "y1": 1.0, "x2": 4.0, "y2": 1.0, "width": 0.2 })
}

/// Whether the edited track starts at (0, 1).
fn reaches_the_west(store: &ItemStore) -> bool {
    store.items.iter().any(|item| {
        item_kiid(item).as_deref() == Some(TRACK)
            && Track::decode(item.value.as_slice()).unwrap().start == Some(vec2(0.0, 1.0))
    })
}

/// Give the tracks and vias in `ids` the net `name`, code `code`.
fn renet(store: &mut ItemStore, ids: &[&str], name: &str, code: i32) {
    for item in &mut store.items {
        if !item_kiid(item).is_some_and(|id| ids.contains(&id.as_str())) {
            continue;
        }
        if any_is(item, "kiapi.board.types.Track") {
            let mut track = Track::decode(item.value.as_slice()).unwrap();
            track.net = Some(net(name, code));
            *item = pack_any(&track, "kiapi.board.types.Track");
        } else {
            let mut via = kiapi::board::types::Via::decode(item.value.as_slice()).unwrap();
            via.net = Some(net(name, code));
            *item = pack_any(&via, "kiapi.board.types.Via");
        }
    }
}

/// KiCad on a run that reaches no GND pad, with a VCC pad at (0, 1): the
/// track reaching it takes the pad's net, and so does the run joined to it.
fn run_onto_vcc(store: &mut ItemStore) {
    if reaches_the_west(store) {
        renet(store, &[TRACK, RUN], "VCC", 2);
    }
}

/// KiCad on a run that reaches a GND pad, with a VCC via and no pad at
/// (0, 1): the via the track reaches takes GND.
fn via_onto_gnd(store: &mut ItemStore) {
    if reaches_the_west(store) {
        renet(store, &[VIA, TEARDROP_VIA], "GND", 1);
    }
}

/// As [`run_onto_vcc`], with the run back on VCC after every commit, the one
/// that restores it too.
fn run_held_on_vcc(store: &mut ItemStore) {
    run_onto_vcc(store);
    renet(store, &[RUN], "VCC", 2);
}

/// As [`run_onto_vcc`], with the segment's start back at (0, 1) after the
/// restore.
fn segment_held_west(store: &mut ItemStore) {
    if store.updates == 1 {
        return run_onto_vcc(store);
    }
    for item in &mut store.items {
        if item_kiid(item).as_deref() == Some(TRACK) {
            let mut track = Track::decode(item.value.as_slice()).unwrap();
            track.start = Some(vec2(0.0, 1.0));
            *item = pack_any(&track, "kiapi.board.types.Track");
        }
    }
}

/// As [`run_onto_vcc`], with the run gone after the restore.
fn run_gone_after_restore(store: &mut ItemStore) {
    if store.updates == 1 {
        return run_onto_vcc(store);
    }
    store
        .items
        .retain(|item| item_kiid(item).as_deref() != Some(RUN));
}

/// As [`run_onto_vcc`], with an item KiCad answers unreadably on the board
/// after the restore.
fn unreadable_after_restore(store: &mut ItemStore) {
    if store.updates == 1 {
        return run_onto_vcc(store);
    }
    store.items.push(unreadable_arc());
}

/// An item KiCad answers unreadably.
fn unreadable_arc() -> prost_types::Any {
    prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.Arc".to_string(),
        value: vec![0xff, 0xff],
    }
}

/// A track as the double reads it back: KiCad 10.0.6 names its net without
/// the code.
fn as_read(mut track: Track) -> Track {
    if let Some(net) = track.net.as_mut() {
        net.code = None;
    }
    track
}

/// The issue's case: lengthened onto a VCC pad, the segment joins a run that
/// reaches no GND pad, and KiCad stores the segment and the run on VCC. Both
/// are put back in a second commit and the edit is refused.
#[tokio::test]
async fn a_run_kicad_moved_to_another_net_is_put_back_and_refused() {
    let scene = Scene::holding(
        Update::Apply,
        vec![pack_any(&run_track(), "kiapi.board.types.Track")],
        run_onto_vcc,
    )
    .await;
    let reports = crate::test_support::RecordingCaptureSink::install(&scene.handler);

    let result = scene.call(to_the_west()).await;

    assert!(result.is_error, "{:?}", result.content);
    assert!(reports.captured().is_empty(), "a typed refusal");
    let answer = body(&result);
    assert!(answer.get("zone_refill").is_none(), "{answer}");
    let error = &answer["error"];
    assert_eq!(error["kind"], "plan_blocked", "{error}");
    assert_eq!(error["operation"], "modify_trace");
    assert_eq!(
        error["reasons"],
        json!([
            format!("trace segment '{TRACK}': KiCad stored it on 'VCC', not 'GND'"),
            format!("track '{RUN}': KiCad moved it from 'GND' to 'VCC'"),
        ])
    );
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("put back"), "{message}");
    let commit = || {
        [
            "BeginCommit".to_string(),
            "EndCommit CMA_COMMIT".to_string(),
        ]
    };
    assert_eq!(scene.writes(), ([commit(), commit()].concat(), 0, 2, 0));
    let segment = Track::decode(scene.item(TRACK).value.as_slice()).unwrap();
    assert_eq!(segment, as_read(original_track()), "the segment is back");
    let run = Track::decode(scene.item(RUN).value.as_slice()).unwrap();
    assert_eq!(run, run_track(), "the run is back on GND");
}

/// The segment keeps its net, but the copper it reaches does not: KiCad gives
/// a VCC via no pad holds the GND of the segment's run. The via is put back
/// on VCC, the segment where it was, and the edit is refused.
#[tokio::test]
async fn other_copper_kicad_moved_to_the_segments_net_is_put_back_and_refused() {
    let scene = Scene::holding(
        Update::Apply,
        vec![pack_any(&vcc_via(), "kiapi.board.types.Via")],
        via_onto_gnd,
    )
    .await;

    let result = scene.call(to_the_west()).await;

    assert!(result.is_error, "{:?}", result.content);
    let error = &body(&result)["error"];
    assert_eq!(error["kind"], "plan_blocked", "{error}");
    assert_eq!(
        error["reasons"],
        json!([format!("via '{VIA}': KiCad moved it from 'VCC' to 'GND'")])
    );
    assert_eq!(scene.writes().2, 2, "the edit and the restore");
    let segment = Track::decode(scene.item(TRACK).value.as_slice()).unwrap();
    assert_eq!(segment, as_read(original_track()), "the segment is back");
    let via = kiapi::board::types::Via::decode(scene.item(VIA).value.as_slice()).unwrap();
    assert_eq!(via, vcc_via(), "the via is back on VCC");
}

/// KiCad before 10.0.7 cannot take a via back with its teardrop settings. It
/// still goes back on its net, and the answer says what it lost (#2111).
#[tokio::test]
async fn a_via_put_back_without_its_teardrop_settings_is_named() {
    let mut via = vcc_via();
    via.id.as_mut().unwrap().value = TEARDROP_VIA.to_string();
    let scene = Scene::holding(
        Update::Apply,
        vec![pack_any(&via, "kiapi.board.types.Via")],
        via_onto_gnd,
    )
    .await;

    let result = scene.call(to_the_west()).await;

    let answer = body(&result);
    assert_eq!(answer["error"]["kind"], "plan_blocked", "{answer}");
    let lost = answer["error"]["reasons"][1].as_str().unwrap();
    assert!(lost.contains("teardrop settings"), "{answer}");
    assert!(lost.contains(TEARDROP_VIA), "{answer}");
    assert!(answer["message"].as_str().unwrap().contains(lost));
    let held = scene.item(TEARDROP_VIA);
    let held = kiapi::board::types::Via::decode(held.value.as_slice()).unwrap();
    assert_eq!(held, via, "the via is back on VCC");
}

/// Asked for no net, the segment stays joined to a run that reaches a GND
/// pad, and KiCad stores it on GND: it alone is put back and the edit refused.
#[tokio::test]
async fn a_segment_kicad_stored_on_another_net_than_asked_is_put_back_and_refused() {
    let scene = Scene::holding(Update::Apply, Vec::new(), |store| {
        let unnetted = store.items.iter().any(|item| {
            item_kiid(item).as_deref() == Some(TRACK)
                && Track::decode(item.value.as_slice()).unwrap().net == Some(net("", 0))
        });
        if unnetted {
            renet(store, &[TRACK], "GND", 1);
        }
    })
    .await;

    let result = scene.call(json!({ "net_name": "" })).await;

    assert!(result.is_error, "{:?}", result.content);
    let error = &body(&result)["error"];
    assert_eq!(error["kind"], "plan_blocked", "{error}");
    assert_eq!(
        error["reasons"],
        json!([format!(
            "trace segment '{TRACK}': KiCad stored it on 'GND', not no net"
        )])
    );
    assert_eq!(scene.writes().2, 2, "the edit and the restore");
    assert_eq!(
        scene.track(),
        as_read(original_track()),
        "the segment is back"
    );
}

/// The restore is not confirmed when KiCad refuses it, when its commit's
/// outcome is unknown however the board reads, or when a read after it shows
/// the run on VCC, the segment where the edit put it, or the run gone, or
/// cannot be taken: the
/// outcome is unknown and names what to inspect, the segment too when KiCad
/// moved only other copper. A reply that is not KiCad's commit reply is
/// reported, as at any commit.
#[tokio::test]
async fn a_restore_kicad_does_not_confirm_is_uncertain() {
    let run = || pack_any(&run_track(), "kiapi.board.types.Track");
    let via = || pack_any(&vcc_via(), "kiapi.board.types.Via");
    let cases: [(&str, Update, Settle, prost_types::Any, &str); 7] = [
        (
            "KiCad refuses the restore",
            Update::RefuseSecond,
            run_onto_vcc,
            run(),
            RUN,
        ),
        (
            "KiCad refuses the via's restore",
            Update::RefuseSecond,
            via_onto_gnd,
            via(),
            VIA,
        ),
        (
            "the restore's commit gets another reply",
            Update::MisansweredSecond,
            run_onto_vcc,
            run(),
            RUN,
        ),
        (
            "the run reads back on VCC",
            Update::Apply,
            run_held_on_vcc,
            run(),
            RUN,
        ),
        (
            "the segment reads back moved",
            Update::Apply,
            segment_held_west,
            run(),
            RUN,
        ),
        (
            "the run is gone",
            Update::Apply,
            run_gone_after_restore,
            run(),
            RUN,
        ),
        (
            "the copper cannot be read back",
            Update::Apply,
            unreadable_after_restore,
            run(),
            RUN,
        ),
    ];
    for (case, update, settle, item, moved) in cases {
        let scene = Scene::holding(update, vec![item], settle).await;
        let reports = crate::test_support::RecordingCaptureSink::install(&scene.handler);

        let result = scene.call(to_the_west()).await;

        assert!(result.is_error, "{case}: {:?}", result.content);
        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "ipc_outcome_unknown", "{case}: {error}");
        assert_eq!(error["retry_safe"], false, "{case}");
        let reason = error["reason"].as_str().unwrap();
        assert!(
            reason.contains("back could not be confirmed")
                && reason.contains(TRACK)
                && reason.contains(moved),
            "{case}: {reason}"
        );
        assert_eq!(
            reports.captured().len(),
            usize::from(matches!(update, Update::MisansweredSecond)),
            "{case}"
        );
    }
}

/// Before the put-back, another call changed copper KiCad moved: the run is
/// back on GND, or the segment has moved. The put-back's commit reads each
/// again and is dropped with nothing written: the outcome is unknown and names
/// what changed. A drop KiCad does not answer with its commit reply is
/// reported, as at any commit.
#[tokio::test]
async fn copper_changed_before_the_put_back_is_not_put_back() {
    let run_on_gnd: Settle = |store| renet(store, &[RUN], "GND", 1);
    let segment_moved: Settle = |store| {
        for item in &mut store.items {
            if item_kiid(item).as_deref() == Some(TRACK) {
                let mut track = Track::decode(item.value.as_slice()).unwrap();
                track.end = Some(vec2(4.0, 2.0));
                *item = pack_any(&track, "kiapi.board.types.Track");
            }
        }
    };
    let changed_run = format!("track '{RUN}'");
    let changed_segment = format!("trace segment '{TRACK}'");
    let cases: [(&str, Update, Settle, &str); 3] = [
        (
            "the run is back on GND",
            Update::Apply,
            run_on_gnd,
            &changed_run,
        ),
        (
            "the segment has moved",
            Update::Apply,
            segment_moved,
            &changed_segment,
        ),
        (
            "the drop gets another reply",
            Update::MisansweredSecond,
            run_on_gnd,
            &changed_run,
        ),
    ];
    for (case, update, between, changed) in cases {
        let run = pack_any(&run_track(), "kiapi.board.types.Track");
        let scene = Scene::spawn(update, vec![run], run_onto_vcc, between, false).await;
        let reports = crate::test_support::RecordingCaptureSink::install(&scene.handler);

        let result = scene.call(to_the_west()).await;

        assert!(result.is_error, "{case}: {:?}", result.content);
        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "ipc_outcome_unknown", "{case}: {error}");
        assert_eq!(error["retry_safe"], false, "{case}");
        let reason = error["reason"].as_str().unwrap();
        let unanswered = matches!(update, Update::MisansweredSecond);
        if unanswered {
            assert!(
                reason.contains("back could not be confirmed"),
                "{case}: {reason}"
            );
        } else {
            assert!(
                reason.ends_with(&format!(
                    "before that could be put back {changed} changed again; nothing was put back"
                )),
                "{case}: {reason}"
            );
        }
        assert_eq!(reports.captured().len(), usize::from(unanswered), "{case}");
        let commits = [
            "BeginCommit",
            "EndCommit CMA_COMMIT",
            "BeginCommit",
            "EndCommit CMA_DROP",
        ];
        assert_eq!(
            scene.writes(),
            (commits.map(String::from).to_vec(), 0, 1, 0),
            "{case}: only the edit was written"
        );
    }
}

/// The board's copper cannot be read inside the edit's commit, before the
/// update: KiCad answers an item unreadably, or its reply is lost. Nothing is
/// sent and the commit is dropped, as what KiCad then moved could not be told.
#[tokio::test]
async fn copper_that_cannot_be_read_before_the_edit_refuses_it() {
    for (case, more, lose_reads, said) in [
        (
            "an unreadable item",
            vec![unreadable_arc()],
            false,
            "unreadable",
        ),
        ("a lost reply", Vec::new(), true, "no usable reply"),
    ] {
        let scene = Scene::spawn(Update::Apply, more, |_| {}, |_| {}, lose_reads).await;

        let result = scene.call(json!({})).await;

        assert!(result.is_error, "{case}: {:?}", result.content);
        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "handler_error", "{case}: {error}");
        let reason = error["reason"].as_str().unwrap();
        assert!(reason.contains(said), "{case}: {reason}");
        let commits = ["BeginCommit", "EndCommit CMA_DROP"];
        assert_eq!(
            scene.writes(),
            (commits.map(String::from).to_vec(), 0, 0, 0),
            "{case}"
        );
    }
}

/// The segment reads back as sent, but the board's copper cannot be read
/// after the commit (an item KiCad answers unreadably): whether KiCad moved
/// any of it to another net is unknown.
#[tokio::test]
async fn copper_that_cannot_be_read_after_the_commit_is_uncertain() {
    let scene = Scene::holding(Update::Apply, Vec::new(), |store| {
        store.items.push(unreadable_arc());
    })
    .await;

    let result = scene.call(json!({})).await;

    assert!(result.is_error, "{:?}", result.content);
    let error = &body(&result)["error"];
    assert_eq!(error["kind"], "ipc_outcome_unknown", "{error}");
    let reason = error["reason"].as_str().unwrap();
    assert!(
        reason.contains(TRACK) && reason.contains("could not be read back"),
        "{reason}"
    );
    assert_eq!(scene.writes().2, 1, "no restore on evidence never read");
}
