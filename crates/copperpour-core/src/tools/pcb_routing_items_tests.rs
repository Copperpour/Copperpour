//! A fake KiCad holding routing, for the `set_routing_lock` served-dispatch
//! tests. It answers deletions too, so a test sees any stray one.
use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::{board_document, spawn_kicad_holding_board};
use copperpour_ipc::gen::kiapi::board::types::{BoardLayer, Net};
use copperpour_ipc::gen::kiapi::common::commands;
use copperpour_ipc::gen::kiapi::common::types::{Distance, ItemRequestStatus, Kiid, Vector2};
use std::sync::{Arc as Shared, Mutex};

const BOARD: &str =
    include_str!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.kicad_pcb");
/// KiCad 10.0.8's `GetItems` answer for that board's pads and via (see the
/// fixture's README).
const CAPTURE: &[u8] =
    include_bytes!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.ipc.bin");

pub(crate) const GND_TRACK_1: &str = "10000000-0000-4000-8000-000000000001";
pub(crate) const GND_TRACK_2: &str = "10000000-0000-4000-8000-000000000002";
pub(crate) const ROW1_TRACK: &str = "10000000-0000-4000-8000-000000000003";
pub(crate) const ROW1_ARC: &str = "10000000-0000-4000-8000-000000000004";
pub(crate) const GND_VIA: &str = "10000000-0000-4000-8000-000000000005";
pub(crate) const ROW1_VIA: &str = "10000000-0000-4000-8000-000000000006";

#[derive(Default)]
pub(crate) struct State {
    pub(crate) items: BTreeMap<String, Item>,
    precommit: Option<BTreeMap<String, Item>>,
    pub(crate) commits: usize,
    pub(crate) updates: usize,
    pub(crate) deletes: usize,
    pub(crate) generation: u32,
    /// The board changes between the dry run and the commit's own check.
    pub(crate) race: bool,
    /// KiCad refuses every item of an update or deletion.
    pub(crate) refuse: bool,
    /// KiCad acknowledges an update or deletion but keeps the items as they were.
    pub(crate) ignore: bool,
    /// KiCad answers the drop of a refused commit without an `EndCommitResponse`,
    /// so the client cannot tell whether the batch was dropped.
    pub(crate) unanswered_drop: bool,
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
fn captured_via(uuid: &str, locked: LockedState) -> Via {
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
    state
}

fn items_response(items: Vec<prost_types::Any>) -> prost_types::Any {
    pack_any(
        &commands::GetItemsResponse {
            status: ItemRequestStatus::IrsOk as i32,
            items,
            ..Default::default()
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

fn answer(
    state: &mut State,
    document: &DocumentSpecifier,
    any: &prost_types::Any,
) -> Option<prost_types::Any> {
    let bytes = any.value.as_slice();
    match any.type_url.rsplit('.').next().unwrap() {
        "SaveDocumentToString" => Some(pack_any(
            &commands::SavedDocumentResponse {
                document: Some(document.clone()),
                contents: format!("{BOARD}\n{:?}/{}", state.items, state.generation),
            },
            "kiapi.common.commands.SavedDocumentResponse",
        )),
        "GetItems" => {
            let request = commands::GetItems::decode(bytes).unwrap();
            let items = state
                .items
                .values()
                .filter(|item| request.types.contains(&(kind_of(item) as i32)))
                .map(Item::pack)
                .collect();
            Some(items_response(items))
        }
        "GetItemsById" => {
            let request = commands::GetItemsById::decode(bytes).unwrap();
            let items = request
                .items
                .iter()
                .filter_map(|id| state.items.get(&id.value))
                .map(Item::pack)
                .collect();
            Some(items_response(items))
        }
        "BeginCommit" => {
            state.commits += 1;
            if state.race {
                state.generation += 1;
            }
            state.precommit = Some(state.items.clone());
            Some(pack_any(
                &commands::BeginCommitResponse {
                    id: id("routing-items"),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ))
        }
        "UpdateItems" => {
            let request = commands::UpdateItems::decode(bytes).unwrap();
            state.updates += 1;
            let mut updated_items = Vec::new();
            for item in &request.items {
                let decoded = Item::decode(item).unwrap().unwrap();
                if !state.refuse && !state.ignore {
                    state
                        .items
                        .insert(decoded.id().unwrap().to_string(), decoded);
                }
                updated_items.push(commands::ItemUpdateResult {
                    status: Some(commands::ItemStatus {
                        code: if state.refuse {
                            commands::ItemStatusCode::IscInvalidData
                        } else {
                            commands::ItemStatusCode::IscOk
                        } as i32,
                        error_message: if state.refuse {
                            "injected refusal".into()
                        } else {
                            String::new()
                        },
                    }),
                    item: Some(item.clone()),
                });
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
            for id in &request.item_ids {
                if !state.refuse && !state.ignore {
                    state.items.remove(&id.value);
                }
                deleted_items.push(commands::ItemDeletionResult {
                    id: Some(id.clone()),
                    status: if state.refuse {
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
            if request.action == commands::CommitAction::CmaDrop as i32 {
                state.items = state.precommit.take().unwrap();
                if state.unanswered_drop {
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

pub(crate) struct Scene {
    _dir: tempfile::TempDir,
    pub(crate) path: std::path::PathBuf,
    pub(crate) state: Shared<Mutex<State>>,
    _server: MockIpcServer,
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
        let server = spawn_kicad_holding_board(&path, move |any| {
            answer(&mut held.lock().unwrap(), &document, any)
        });
        let handler = McpHandler::new(crate::tools::ServerConfig {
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
}

/// An issue reporter with capture on and automatic sending off, storing
/// reports in `dir` only.
#[cfg(feature = "issue-reporting")]
pub(crate) fn isolated_reporter(
    handler: &McpHandler,
    dir: &Path,
) -> Shared<crate::issue_reporting::IssueReporter> {
    use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
    let reporter = Shared::new(IssueReporter::with_overrides(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: false,
        },
        None,
        Some(dir.join("pending-reports")),
        None,
        None,
        "stdio".into(),
        None,
    ));
    handler.set_issue_reporter(reporter.clone());
    let config = reporter.effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    assert!(reporter.list_pending().is_empty());
    reporter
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
        json!(["UUIDs [10000000-0000-4000-8000-999999999999] are not tracks, arcs or vias on the board"])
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
}

/// Exactly one of `uuids`, `nets` and `all` is required, `all` must be true,
/// and each tool's arguments are checked before KiCad is asked anything.
#[tokio::test]
async fn malformed_selections_are_refused_before_kicad_is_asked() {
    let scene = Scene::new(fixture()).await;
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
    ] {
        let (error, body) = scene.call(tool, args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{args}: {body}");
    }
    // The direct handler path refuses the same shapes itself.
    for (args, field) in [
        (json!({"nets": ["GND"], "uuids": [GND_VIA]}), "uuids"),
        (json!({"nets": ["GND", "GND"]}), "nets"),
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

/// Expected refusals are typed and leave no pending issue report; an
/// unconfirmed write stays reportable.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn refusals_are_not_reported_and_an_uncertain_write_is() {
    let mut state = fixture();
    state.ignore = true;
    let scene = Scene::new(state).await;
    let dir = tempfile::tempdir().unwrap();
    let reporter = isolated_reporter(&scene.handler, dir.path());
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
    ];
    for (tool, args, kind) in refusals {
        let (error, body) = scene.call(tool, args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{args}: {body}");
        assert!(!body["message"].as_str().unwrap().is_empty(), "{body}");
        assert!(reporter.list_pending().is_empty(), "{tool} {args}");
    }

    let (_, error, body) = scene
        .plan_and_apply(
            "set_routing_lock",
            json!({"locked": true, "uuids": [GND_TRACK_1]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    let captured = reporter.list_pending();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].count, 1);
    assert_eq!(
        captured[0].payload.tool.as_deref(),
        Some("set_routing_lock")
    );
    assert_eq!(
        captured[0].payload.error_kind.as_deref(),
        Some("mutation_outcome_uncertain")
    );
}
