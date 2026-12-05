//! Served-dispatch checks of `set_routing_lock` against the fake KiCad in
//! `pcb_routing_items_tests` (two GND tracks, a ROW1 track and arc, a GND via
//! and a locked ROW1 via).
use super::super::pcb_routing_items::tests::*;
use serde_json::{json, Value};

const TOOL: &str = "set_routing_lock";

/// Locking a net's routing changes only that net's unlocked items, in one
/// commit, keeps every other property, and the readback confirms it.
#[tokio::test]
async fn locking_a_net_locks_only_its_unlocked_items() {
    let scene = Scene::new(fixture()).await;
    let before = scene.items();
    let (plan, error, done) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["ROW1"]}))
        .await;
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["changed_count"], 2, "{plan}");
    assert_eq!(plan["changed"], json!({"arc": 1, "track": 1}));
    assert_eq!(plan["changed_uuids"], json!([ROW1_TRACK, ROW1_ARC]));
    assert_eq!(plan["already_in_state_count"], 1, "{plan}");
    assert_eq!(plan["source"], "ipc_plan");

    assert!(!error, "{done}");
    assert_eq!(done["dry_run"], false);
    assert_eq!(done["source"], "ipc_readback");
    assert_eq!(done["outcome"]["status"], "complete", "{done}");
    assert_eq!(done["outcome"]["completed"], 2, "{done}");
    assert_eq!(scene.writes(), (1, 0));
    assert!(scene.locked(ROW1_TRACK) && scene.locked(ROW1_ARC) && scene.locked(ROW1_VIA));
    assert!(!scene.locked(GND_TRACK_1) && !scene.locked(GND_TRACK_2) && !scene.locked(GND_VIA));
    let after = scene.items();
    for (id, item) in &before {
        let expected = if [ROW1_TRACK, ROW1_ARC].contains(&id.as_str()) {
            item.with_locked(copperpour_ipc::gen::kiapi::common::types::LockedState::LsLocked)
        } else {
            item.clone()
        };
        assert_eq!(after[id], expected, "{id}");
    }
}

/// `all` with `item_types` narrows to vias; unlocking leaves other kinds.
#[tokio::test]
async fn all_with_item_types_changes_only_those_kinds() {
    let scene = Scene::new(fixture()).await;
    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"locked": false, "all": true, "item_types": ["via"]}),
        )
        .await;
    assert_eq!(plan["changed"], json!({"via": 1}), "{plan}");
    assert_eq!(plan["already_in_state_count"], 1, "{plan}");
    assert!(!error, "{done}");
    assert!(!scene.locked(ROW1_VIA));
}

/// Items already in the requested state are counted, not sent: an apply
/// with nothing to change opens no commit.
#[tokio::test]
async fn items_already_in_the_state_are_reported_not_changed() {
    let scene = Scene::new(fixture()).await;
    let (plan, error, _) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "all": true}))
        .await;
    assert!(!error);
    assert_eq!(plan["changed_count"], 5);
    let (again, error, done) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "all": true}))
        .await;
    assert!(!error, "{done}");
    assert_eq!(again["changed_count"], 0);
    assert_eq!(again["already_in_state_count"], 6);
    assert_eq!(done["unchanged"], true, "{done}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.updates), (1, 1));
}

/// A net with no routing is named, not refused, so a typo shows in the plan.
#[tokio::test]
async fn a_net_without_routing_is_named() {
    let scene = Scene::new(fixture()).await;
    let (error, plan) = scene
        .call(TOOL, json!({"locked": true, "nets": ["GND", "ROW9"]}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["nets_without_routing"], json!(["ROW9"]));
    assert_eq!(plan["changed_count"], 3);
}

/// Apply needs the dry run's revision; a revision from another board state
/// or for the opposite lock state is stale and sends nothing.
#[tokio::test]
async fn a_stale_or_missing_revision_is_refused() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene
        .call(TOOL, json!({"locked": true, "all": true, "dry_run": false}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "expected_plan_revision", "{body}");
    assert_eq!(body["outcome"]["status"], "failed", "{body}");

    let (_, unlock) = scene
        .call(TOOL, json!({"locked": false, "nets": ["ROW1"]}))
        .await;
    let (_, lock) = scene
        .call(TOOL, json!({"locked": true, "nets": ["ROW1"]}))
        .await;
    assert_ne!(unlock["plan_revision"], lock["plan_revision"]);
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["ROW1"], "dry_run": false,
                "expected_plan_revision": unlock["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");

    scene.state.lock().unwrap().generation += 1;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["ROW1"], "dry_run": false,
                "expected_plan_revision": lock["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("Nothing was written"));
    assert_eq!(scene.writes(), (0, 0));
}

/// A board change between the plan and the commit is caught inside the
/// commit, before any update is sent.
#[tokio::test]
async fn a_change_inside_the_commit_sends_no_update() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene.call(TOOL, json!({"locked": true, "all": true})).await;
    scene.state.lock().unwrap().race = true;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "all": true, "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert!(!scene.locked(GND_TRACK_1));
}

/// KiCad refusing the update drops the commit; the original lock states are
/// read back and the request is refused, not reported uncertain.
#[tokio::test]
async fn a_refused_update_is_refused_with_the_originals_verified() {
    let mut state = fixture();
    state.refuse = true;
    let scene = Scene::new(state).await;
    let before = scene.items();
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body.to_string().contains("original lock states verified"),
        "{body}"
    );
    assert_eq!(scene.writes(), (1, 0));
    assert_eq!(scene.items(), before);
}

/// A refused update whose drop KiCad does not confirm leaves the outcome
/// unknown: mutation_outcome_uncertain, not a refusal, even though the lock
/// states read back unchanged.
#[tokio::test]
async fn an_unconfirmed_drop_is_uncertain() {
    let mut state = fixture();
    state.refuse = true;
    state.unanswered_drop = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("batch outcome cannot be confirmed"),
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
}

/// A commit KiCad acknowledges but whose readback still shows the old lock
/// state is mutation_outcome_uncertain, naming the UUIDs to inspect.
#[tokio::test]
async fn a_readback_that_differs_is_uncertain() {
    let mut state = fixture();
    state.ignore = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(body["outcome"]["status"], "uncertain", "{body}");
    assert_eq!(body["outcome"]["requested"], 3, "{body}");
    assert_eq!(
        body["outcome"]["retry"]["scope"], "inspect_target",
        "{body}"
    );
}

/// Run only against a running KiCad holding a disposable copy of
/// copperpour-ipc/tests/fixtures/teardrops_kicad10.kicad_pcb, whose GND
/// routing (two tracks and a via) is saved locked. It unlocks that routing
/// and locks it again, leaving the board as it was:
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_ROUTING_BOARD=... cargo test -p copperpour-core
/// --locked live_routing_lock_round_trip -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a running KiCad GUI with its IPC API enabled and a disposable board"]
async fn live_routing_lock_round_trip() {
    use crate::mcp::handler::McpHandler;
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_ROUTING_BOARD")
            .expect("name a disposable open board, never a user's design"),
    );
    let handler = McpHandler::new(crate::tools::ServerConfig {
        ipc_address: std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET"),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let call = |name: &'static str, mut args: Value| {
        args["board"] = json!(path);
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(json!({"jsonrpc": "2.0", "id": 1,
                    "method": "tools/call", "params": {"name": name, "arguments": args}}))
                .await
                .unwrap();
            let result = response.result.unwrap();
            let body: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            (result["isError"] == true, body)
        }
    };
    let apply = |name: &'static str, args: Value| {
        let call = &call;
        async move {
            let (error, plan) = call(name, args.clone()).await;
            assert!(!error, "{name}: {plan}");
            let mut apply = args;
            apply["dry_run"] = json!(false);
            apply["expected_plan_revision"] = plan["plan_revision"].clone();
            let (error, done) = call(name, apply).await;
            assert!(!error, "{name}: {done}");
            (plan, done)
        }
    };
    let (plan, _) = apply(TOOL, json!({"locked": false, "nets": ["GND"]})).await;
    assert_eq!(plan["changed_count"], 3, "{plan}");
    let (_, again) = call(TOOL, json!({"locked": false, "nets": ["GND"]})).await;
    assert_eq!(again["changed_count"], 0, "{again}");
    assert_eq!(again["already_in_state_count"], 3, "{again}");

    let (relocked, _) = apply(TOOL, json!({"locked": true, "nets": ["GND"]})).await;
    assert_eq!(relocked["changed_count"], 3, "{relocked}");
}
