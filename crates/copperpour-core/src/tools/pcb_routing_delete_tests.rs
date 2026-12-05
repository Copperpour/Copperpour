//! Served-dispatch checks of `delete_routing` against the fake KiCad in
//! `pcb_routing_items_tests` (two GND tracks, a ROW1 track and arc, KiCad's
//! GND via and a locked ROW1 via).
use super::super::pcb_routing_items::tests::*;
use serde_json::{json, Value};

const TOOL: &str = "delete_routing";

/// Deleting a net's routing reports its copper per net and a restore plan in
/// `apply_copper`'s shape, then removes exactly those items in one commit
/// and reads each one back as absent.
#[tokio::test]
async fn deleting_a_net_reports_its_copper_and_removes_only_it() {
    let scene = Scene::new(fixture()).await;
    let before = scene.items();
    let (plan, error, done) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["changed_count"], 3, "{plan}");
    assert_eq!(
        plan["deleted_uuids"],
        json!([GND_TRACK_1, GND_TRACK_2, GND_VIA])
    );
    let gnd = &plan["nets"]["GND"];
    assert_eq!(gnd["track_count"], 2, "{plan}");
    assert_eq!(gnd["arc_count"], 0, "{plan}");
    assert_eq!(gnd["via_count"], 1, "{plan}");
    assert_eq!(gnd["length_mm"], 10.0, "{plan}");
    assert_eq!(gnd["length_mm_by_layer"], json!({"B.Cu": 5.0, "F.Cu": 5.0}));
    // The via is KiCad 10.0.8's own message for the fixture's 0.6/0.3 mm via.
    assert_eq!(
        plan["restore_plan"],
        json!({
            "tracks": [
                {"start": {"x": 100.0, "y": 50.0}, "end": {"x": 105.0, "y": 50.0},
                 "layer": "F.Cu", "net": "GND", "width": 0.25},
                {"start": {"x": 105.0, "y": 50.0}, "end": {"x": 105.0, "y": 55.0},
                 "layer": "B.Cu", "net": "GND", "width": 0.25}
            ],
            "vias": [
                {"position": {"x": 105.0, "y": 50.0}, "net": "GND", "drill": 0.3, "size": 0.6}
            ]
        })
    );
    assert_eq!(plan["not_restorable"], json!([]));

    assert!(!error, "{done}");
    assert_eq!(done["source"], "ipc_readback");
    assert_eq!(done["refill_required_before_drc"], true);
    assert_eq!(done["outcome"]["completed"], 3, "{done}");
    assert_eq!(scene.writes(), (0, 1));
    let mut expected = before;
    for id in [GND_TRACK_1, GND_TRACK_2, GND_VIA] {
        expected.remove(id);
    }
    assert_eq!(scene.items(), expected);
}

/// The restore plan is a valid `apply_copper` request as served.
#[tokio::test]
async fn the_restore_plan_is_an_apply_copper_request() {
    let scene = Scene::new(fixture()).await;
    let (error, plan) = scene
        .call(TOOL, json!({"all": true, "include_locked": true}))
        .await;
    assert!(!error, "{plan}");
    let mut restore = plan["restore_plan"].clone();
    restore["board"] = json!(scene.path);
    let apply_copper = super::super::pcb_copper_apply::tool();
    let errors: Vec<_> = apply_copper
        .input_validator
        .iter_errors(&restore)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}: {restore}");
}

/// A locked item refuses the request unless include_locked is set. An arc,
/// which apply_copper cannot create, and a via KiCad sent without its
/// padstack are deleted but listed as not restorable.
#[tokio::test]
async fn locked_items_need_include_locked_and_arcs_are_not_restorable() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene.call(TOOL, json!({"nets": ["ROW1"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains(ROW1_VIA), "{body}");

    let (plan, error, done) = scene
        .plan_and_apply(TOOL, json!({"nets": ["ROW1"], "include_locked": true}))
        .await;
    assert_eq!(plan["locked_deleted_count"], 1);
    assert_eq!(plan["nets"]["ROW1"]["arc_count"], 1);
    assert_eq!(plan["not_restorable"], json!([ROW1_ARC, ROW1_VIA]));
    assert_eq!(plan["restore_plan"]["vias"], json!([]));
    // A 10 mm track, then a 10 mm chord with a 2 mm sagitta (radius 7.25 mm).
    assert_eq!(plan["nets"]["ROW1"]["length_mm"], 21.035, "{plan}");
    assert!(!error, "{done}");
    assert!(scene.items().values().all(|item| item.net() == "GND"));
}

/// A net with no routing is named, and an apply with nothing selected opens
/// no commit.
#[tokio::test]
async fn a_net_without_routing_is_named_and_deletes_nothing() {
    let scene = Scene::new(fixture()).await;
    let (plan, error, done) = scene.plan_and_apply(TOOL, json!({"nets": ["ROW9"]})).await;
    assert_eq!(plan["nets_without_routing"], json!(["ROW9"]));
    assert_eq!(plan["changed_count"], 0);
    assert!(!error, "{done}");
    assert_eq!(done["unchanged"], true, "{done}");
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// Apply needs the dry run's revision and refuses once the board changed,
/// deleting nothing.
#[tokio::test]
async fn a_stale_or_missing_revision_deletes_nothing() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene
        .call(TOOL, json!({"uuids": [GND_TRACK_1], "dry_run": false}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "expected_plan_revision", "{body}");

    let (_, plan) = scene.call(TOOL, json!({"uuids": [GND_TRACK_1]})).await;
    scene.state.lock().unwrap().generation += 1;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.items().len(), 6);
}

/// A change between the plan and the commit is caught inside the commit.
#[tokio::test]
async fn a_change_inside_the_commit_deletes_nothing() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene.call(TOOL, json!({"uuids": [GND_TRACK_1]})).await;
    scene.state.lock().unwrap().race = true;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
}

/// KiCad refusing the deletion drops the commit; every item is read back
/// present and the request is refused, not reported uncertain.
#[tokio::test]
async fn a_refused_deletion_is_refused_with_every_item_present() {
    let mut state = fixture();
    state.refuse = true;
    let scene = Scene::new(state).await;
    let before = scene.items();
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body.to_string().contains("every item verified present"),
        "{body}"
    );
    assert_eq!(scene.writes(), (0, 1));
    assert_eq!(scene.items(), before);
}

/// A refused deletion that KiCad carried out all the same, and did not undo
/// on the drop, is mutation_outcome_uncertain naming the UUIDs, never
/// plan_blocked.
#[tokio::test]
async fn a_refused_deletion_that_applied_is_uncertain() {
    let mut state = fixture();
    state.refuse_but_apply = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(scene.state.lock().unwrap().drops, 1);
    assert!(!scene.items().contains_key(GND_TRACK_1));
}

/// A publish KiCad answers without an `EndCommitResponse` may have landed: it
/// is mutation_outcome_uncertain, and no drop is sent to undo it.
#[tokio::test]
async fn an_unacknowledged_publish_is_uncertain_and_not_rolled_back() {
    let mut state = fixture();
    state.untyped_publish = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops), (1, 0));
    assert!(!state.items.contains_key(GND_TRACK_1));
}

/// A refused deletion whose drop KiCad does not confirm leaves the outcome
/// unknown: mutation_outcome_uncertain, not a refusal.
#[tokio::test]
async fn an_unconfirmed_drop_is_uncertain() {
    let mut state = fixture();
    state.refuse = true;
    state.unanswered_drop = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("deletion outcome cannot be confirmed"),
        "{body}"
    );
}

/// A board read inside the commit that gets no usable reply sends no
/// deletion: the commit is dropped and, once KiCad confirms the drop, the
/// request is refused. Without that confirmation the commit may still be
/// open, which is mutation_outcome_uncertain.
#[tokio::test]
async fn a_lost_read_inside_the_commit_drops_it() {
    let mut state = fixture();
    state.lost_read_in_commit = true;
    let scene = Scene::new(state).await;
    let before = scene.items();
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("nothing was deleted"), "{body}");
    assert_eq!(scene.state.lock().unwrap().drops, 1);
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.items(), before);

    let mut state = fixture();
    state.lost_read_in_commit = true;
    state.unanswered_drop = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string().contains("commit state is unknown"),
        "{body}"
    );
    assert!(body.to_string().contains("may still be open"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(scene.writes(), (0, 0));
}

/// The revision binds the request's selector and kinds, not only what they
/// select: a net added that selects nothing is stale, while a reordered list
/// is the same request.
#[tokio::test]
async fn the_revision_is_bound_to_the_request() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene.call(TOOL, json!({"nets": ["GND"]})).await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"nets": ["GND", "GND_TYPO"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));

    let (_, plan) = scene
        .call(
            TOOL,
            json!({"nets": ["ROW1", "GND"], "include_locked": true}),
        )
        .await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"nets": ["GND", "ROW1"], "include_locked": true, "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(!error, "{body}");
    assert_eq!(body["changed_count"], 6, "{body}");
}

/// A board text whose reply names another board is refused before anything
/// is planned, and nothing is deleted. KiCad shouldn't send one, so it is
/// served as an unexpected failure (`handler_error`), as in `set_routing_lock`.
#[tokio::test]
async fn a_board_text_naming_another_board_is_refused() {
    let mut state = fixture();
    state.other_board_text_first = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene.call(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(body.get("plan_revision").is_none(), "{body}");
    assert!(
        body.to_string()
            .contains("snapshot response names a different or missing document"),
        "{body}"
    );
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.deletes), (0, 0));
}

/// A board text read inside the commit whose reply names another board
/// deletes nothing: the commit is dropped and the request refused.
#[tokio::test]
async fn a_board_text_naming_another_board_inside_the_commit_deletes_nothing() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene.call(TOOL, json!({"uuids": [GND_TRACK_1]})).await;
    scene.state.lock().unwrap().other_board_text_inside = true;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("nothing was deleted"), "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops, state.deletes), (1, 1, 0));
}

/// A first board read that gets no usable reply, before any commit, sent
/// nothing: it is refused (plan_blocked), not reported as an uncertain write.
#[tokio::test]
async fn a_lost_first_read_is_refused_with_nothing_sent() {
    let mut state = fixture();
    state.lost_first_read = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene.call(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("nothing was sent"), "{body}");
    assert_eq!(body["outcome"]["retry"]["safe"], true, "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.deletes), (0, 0));
}

/// A lost `BeginCommit` reply leaves no commit id to drop. Nothing was
/// deleted, but KiCad may hold the commit open, so the outcome is uncertain
/// and the reason names both replies it could have been.
#[tokio::test]
async fn a_lost_begin_commit_reply_is_uncertain_with_nothing_deleted() {
    let mut state = fixture();
    state.untyped_begin = true;
    let scene = Scene::new(state).await;
    let before = scene.items();
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let text = body.to_string();
    assert!(text.contains("no deletion was sent"), "{body}");
    assert!(
        text.contains("no reply to BeginCommit or to the drop"),
        "{body}"
    );
    assert!(text.contains("may still be open"), "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops, state.deletes), (1, 0, 0));
    drop(state);
    assert_eq!(scene.items(), before);
}

/// A deletion KiCad acknowledges but whose items are still there is
/// mutation_outcome_uncertain, naming the items still present.
#[tokio::test]
async fn items_still_present_after_the_commit_are_uncertain() {
    let mut state = fixture();
    state.ignore = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(body["outcome"]["status"], "uncertain", "{body}");
    assert_eq!(
        body["outcome"]["retry"]["scope"], "inspect_target",
        "{body}"
    );
}

/// Run only against a running KiCad holding a disposable copy of
/// copperpour-ipc/tests/fixtures/teardrops_kicad10.kicad_pcb, whose GND
/// routing (two tracks and a via) is saved locked. It deletes that routing,
/// puts it back from the restore plan and locks it again:
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_ROUTING_BOARD=... cargo test -p copperpour-core
/// --locked live_routing_delete_and_restore -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a running KiCad GUI with its IPC API enabled and a disposable board"]
async fn live_routing_delete_and_restore() {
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
    let (error, locked) = call(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{locked}");
    assert_eq!(locked["error"]["kind"], "plan_blocked", "{locked}");

    let (plan, deleted) = apply(TOOL, json!({"nets": ["GND"], "include_locked": true})).await;
    assert_eq!(plan["nets"]["GND"]["track_count"], 2, "{plan}");
    assert_eq!(plan["nets"]["GND"]["via_count"], 1, "{plan}");
    assert_eq!(deleted["source"], "ipc_readback", "{deleted}");
    let (_, gone) = call(TOOL, json!({"nets": ["GND"]})).await;
    assert_eq!(gone["changed_count"], 0, "{gone}");

    apply("apply_copper", plan["restore_plan"].clone()).await;
    let (relocked, _) = apply("set_routing_lock", json!({"locked": true, "nets": ["GND"]})).await;
    assert_eq!(relocked["changed_count"], 3, "{relocked}");
}
