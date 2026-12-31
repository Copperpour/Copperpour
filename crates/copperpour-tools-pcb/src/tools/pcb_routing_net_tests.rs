//! Served-dispatch checks of `set_routing_net` against the fake KiCad in
//! `pcb_routing_items_tests` (two GND tracks, a ROW1 track and arc, KiCad's
//! GND via and a locked ROW1 via; nets GND, ROW1 and VCC).

use super::super::pcb_routing_items::Item;
use super::super::pcb_routing_items::tests::*;
use super::{classify_commit_transport_error, parse};
use copperpour_ipc::client::IpcBatchRecovered;
use copperpour_ipc::proto::kiapi::board::types::{Net, NetCode};
use copperpour_ipc::proto::kiapi::common::types::{Kiid, LockedState};
use serde_json::json;

const TOOL: &str = "set_routing_net";

/// Re-netting a net's routing updates tracks, arcs and vias in one commit,
/// preserves all non-net properties (geometry, arc midpoint, via padstack and
/// lock state), and reports from the post-commit readback.
#[tokio::test]
async fn renetting_a_net_updates_tracks_arcs_and_vias_in_one_commit() {
    let scene = Scene::new(fixture()).await;
    let before = scene.items();
    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "VCC", "nets": ["ROW1"], "include_locked": true}),
        )
        .await;
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["net"], "VCC");
    assert_eq!(plan["changed_count"], 3, "{plan}");
    assert_eq!(plan["changed"], json!({"arc": 1, "track": 1, "via": 1}));
    assert_eq!(
        plan["changed_uuids"],
        json!([ROW1_TRACK, ROW1_ARC, ROW1_VIA])
    );
    assert_eq!(
        plan["previous_nets"],
        json!({"ROW1": {"arc": 1, "track": 1, "via": 1}})
    );
    assert_eq!(plan["locked_changed_count"], 1, "{plan}");
    assert_eq!(plan["already_on_net_count"], 0, "{plan}");
    assert_eq!(plan["nets_without_routing"], json!([]));
    assert_eq!(plan["source"], "ipc_plan");

    assert!(!error, "{done}");
    assert_eq!(done["dry_run"], false);
    assert_eq!(done["net"], "VCC");
    assert_eq!(done["source"], "ipc_readback");
    assert_eq!(done["refill_required_before_drc"], true);
    assert_eq!(done["undo"], "One KiCad undo step; board not saved");
    assert_eq!(done["outcome"]["status"], "complete", "{done}");
    assert_eq!(done["outcome"]["completed"], 3, "{done}");
    assert_eq!(scene.writes(), (1, 0));
    assert_eq!(scene.state.lock().unwrap().commits, 1);

    assert_eq!(scene.item_net(ROW1_TRACK), "VCC");
    assert_eq!(scene.item_net(ROW1_ARC), "VCC");
    assert_eq!(scene.item_net(ROW1_VIA), "VCC");
    assert!(scene.locked(ROW1_VIA), "lock state must be preserved");
    assert_eq!(scene.item_net(GND_TRACK_1), "GND");
    assert_eq!(scene.item_net(GND_TRACK_2), "GND");
    assert_eq!(scene.item_net(GND_VIA), "GND");

    let after = scene.items();
    for (id, item) in &before {
        assert_eq!(
            after[id].with_net(None),
            item.with_net(None),
            "non-net property changed for {id}"
        );
    }
    let Item::Arc(arc) = &after[ROW1_ARC] else {
        panic!("{ROW1_ARC} is no longer an arc");
    };
    assert_eq!(
        arc.mid.as_ref().map(|mid| (mid.x_nm, mid.y_nm)),
        Some((45_000_000, 12_000_000))
    );
}

/// `uuids` matches case-insensitively, `item_types` narrows the selection,
/// unconnected copper is accepted as a source item, and KiCad 10.0.6's
/// omitted-netcode readback matches.
#[tokio::test]
async fn uuids_item_types_unconnected_copper_and_omitted_net_code_work() {
    let mut state = fixture();
    state.strip_net_code_on_update = true;
    let mut loose = state.items[GND_TRACK_1].clone();
    let loose_id = "c0000000-0000-4000-8000-000000000001";
    if let Item::Track(track) = &mut loose {
        track.id = Some(Kiid {
            value: loose_id.into(),
        });
        track.net = None;
    }
    state.items.insert(loose_id.into(), loose);
    let scene = Scene::new(state).await;

    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "VCC", "uuids": [GND_TRACK_1.to_uppercase(), loose_id]}),
        )
        .await;
    assert_eq!(plan["changed_count"], 2, "{plan}");
    assert_eq!(
        plan["previous_nets"],
        json!({"": {"track": 1}, "GND": {"track": 1}})
    );
    assert!(!error, "{done}");
    assert_eq!(scene.item_net(GND_TRACK_1), "VCC");
    assert_eq!(scene.item_net(loose_id), "VCC");

    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "GND", "all": true, "item_types": ["arc"]}),
        )
        .await;
    assert_eq!(plan["changed"], json!({"arc": 1}), "{plan}");
    assert!(!error, "{done}");
    assert_eq!(scene.item_net(ROW1_ARC), "GND");
}

/// Items already on the target net are counted and not sent; a selection whose
/// items are all already on the target net (even if locked) opens no commit
/// and returns `unchanged: true`. Requested nets with no routing are named.
#[tokio::test]
async fn items_already_on_target_net_are_counted_and_noop_opens_no_commit() {
    let scene = Scene::new(fixture()).await;
    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "ROW1", "nets": ["ROW1", "NO_SUCH_ROUTING"]}),
        )
        .await;
    assert_eq!(plan["changed_count"], 0, "{plan}");
    assert_eq!(plan["already_on_net_count"], 3, "{plan}");
    assert_eq!(plan["nets_without_routing"], json!(["NO_SUCH_ROUTING"]));
    assert!(!error, "{done}");
    assert_eq!(done["unchanged"], true, "{done}");
    assert_eq!(done["source"], "ipc_readback");
    assert!(done.get("refill_required_before_drc").is_none(), "{done}");
    {
        let state = scene.state.lock().unwrap();
        assert_eq!((state.commits, state.updates), (0, 0));
    }

    // Mixed selection: ROW1_VIA is locked and already on ROW1, so moving
    // all unlocked GND items onto ROW1 does not require include_locked.
    let (plan, error, done) = scene
        .plan_and_apply(TOOL, json!({"net": "ROW1", "all": true}))
        .await;
    assert_eq!(plan["changed_count"], 3, "{plan}");
    assert_eq!(plan["already_on_net_count"], 3, "{plan}");
    assert_eq!(plan["locked_changed_count"], 0, "{plan}");
    assert!(!error, "{done}");
    assert_eq!(scene.writes(), (1, 0));
    assert_eq!(scene.item_net(GND_VIA), "ROW1");
}

/// `limit` bounds only the listed UUIDs: `changed_count` and `changed` count
/// every changed item, and the plan applies, every item re-netted, under
/// another limit.
#[tokio::test]
async fn limit_bounds_only_the_listed_uuids() {
    let scene = Scene::new(fixture()).await;
    let args = json!({"net": "VCC", "all": true, "include_locked": true});
    let (error, plan) = scene.call(TOOL, args.clone()).await;
    assert!(!error, "{plan}");
    assert_eq!(
        plan["changed_uuids"],
        json!([
            GND_TRACK_1,
            GND_TRACK_2,
            ROW1_TRACK,
            ROW1_ARC,
            GND_VIA,
            ROW1_VIA
        ])
    );
    assert_eq!(plan["changed_shown"], 6, "{plan}");
    assert_eq!(plan["changed_truncated"], false);

    let mut bounded = args.clone();
    bounded["limit"] = json!(1);
    let (error, plan) = scene.call(TOOL, bounded).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 6, "{plan}");
    assert_eq!(plan["changed"], json!({"arc": 1, "track": 3, "via": 2}));
    assert_eq!(plan["changed_uuids"], json!([GND_TRACK_1]));
    assert_eq!(plan["changed_shown"], 1);
    assert_eq!(plan["changed_truncated"], true);

    let mut apply = args;
    apply["limit"] = json!(0);
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, done) = scene.call(TOOL, apply).await;
    assert!(!error, "{done}");
    assert_eq!(done["changed_count"], 6, "{done}");
    assert_eq!(done["changed_uuids"], json!([]));
    assert_eq!(done["changed_truncated"], true);
    assert_eq!(scene.writes(), (1, 0));
    for id in scene.items().keys() {
        assert_eq!(scene.item_net(id), "VCC", "{id}");
    }
}

/// With no `limit`, 50 changed UUIDs are listed and `changed_count` counts
/// every changed item.
#[tokio::test]
async fn fifty_changed_uuids_are_listed_when_no_limit_is_named() {
    let mut state = fixture();
    for n in 1..=50 {
        let uuid = format!("c0000000-0000-4000-8000-{n:012}");
        let mut track = state.items[GND_TRACK_1].clone();
        if let Item::Track(copy) = &mut track {
            copy.id = Some(Kiid {
                value: uuid.clone(),
            });
        }
        state.items.insert(uuid, track);
    }
    let scene = Scene::new(state).await;
    let (error, plan) = scene
        .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 53, "{plan}");
    assert_eq!(plan["changed_shown"], 50);
    assert_eq!(plan["changed_truncated"], true);
    assert_eq!(plan["changed_uuids"].as_array().map(Vec::len), Some(50));
}

/// A locked item (or one with unknown lock state) whose net would change
/// refuses the request unless `include_locked: true`.
#[tokio::test]
async fn locked_or_unknown_lock_state_items_require_include_locked() {
    let mut state = fixture();
    let unknown_lock = state.items[GND_TRACK_1].with_locked(LockedState::LsUnknown);
    state.items.insert(GND_TRACK_1.into(), unknown_lock);
    let scene = Scene::new(state).await;

    for (args, expected_uuid) in [
        (json!({"net": "VCC", "nets": ["ROW1"]}), ROW1_VIA),
        (json!({"net": "VCC", "uuids": [GND_TRACK_1]}), GND_TRACK_1),
    ] {
        let (error, body) = scene.call(TOOL, args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body.to_string().contains(expected_uuid), "{body}");
        assert!(body.to_string().contains("include_locked"), "{body}");
    }
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// Unknown target nets and net 0 entries are refused as `invalid_argument`
/// before any write, and direct handler parsing rejects blank `net` values.
#[tokio::test]
async fn unknown_net_net_zero_and_blank_net_are_refused() {
    let mut state = fixture();
    state.nets.push(Net {
        code: Some(NetCode { value: 0 }),
        name: "ZERO_CODE_NET".into(),
    });
    let scene = Scene::new(state).await;

    for bad_net in ["NO_SUCH_NET", "ZERO_CODE_NET"] {
        let (error, body) = scene
            .call(TOOL, json!({"net": bad_net, "nets": ["GND"]}))
            .await;
        assert!(error, "{bad_net}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "net", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was written"),
            "{body}"
        );
    }
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.state.lock().unwrap().commits, 0);

    for bad in [
        json!({"all": true}),
        json!({"net": "", "all": true}),
        json!({"net": "   ", "all": true}),
        json!({"net": "VCC", "all": true, "include_locked": "yes"}),
    ] {
        let refusal = parse(&bad).unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&refusal).as_deref(),
            Some("invalid_argument"),
            "{bad}: {:?}",
            refusal.content
        );
    }
}

/// Invalid or wrong-type UUIDs refuse the entire request with `plan_blocked`.
#[tokio::test]
async fn invalid_or_wrong_type_uuid_is_refused() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "uuids": [GND_TRACK_1, "10000000-0000-4000-8000-999999999999"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body.to_string()
            .contains("10000000-0000-4000-8000-999999999999"),
        "{body}"
    );

    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "item_types": ["via"], "uuids": [GND_TRACK_1, GND_VIA]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains(GND_TRACK_1), "{body}");
    assert_eq!(scene.writes(), (0, 0));
}

/// Any change between dry run and apply — target net, target netcode,
/// `include_locked`, selector, board generation, or an already-on-net item —
/// makes the revision `stale_target`.
#[tokio::test]
async fn stale_revision_catches_request_net_policy_and_board_changes() {
    let mut state = fixture();
    state.freeze_text = true;
    let scene = Scene::new(state).await;

    let (_, plan_vcc) = scene
        .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    let rev_vcc = plan_vcc["plan_revision"].clone();

    // Different target net.
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "ROW1", "nets": ["GND"], "dry_run": false, "expected_plan_revision": rev_vcc}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");

    // Different include_locked flag.
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "nets": ["GND"], "include_locked": true, "dry_run": false,
                "expected_plan_revision": rev_vcc}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");

    // Different selector matching the same items.
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "uuids": [GND_TRACK_1, GND_TRACK_2, GND_VIA], "dry_run": false,
                "expected_plan_revision": rev_vcc}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");

    // Target netcode changed on the board even with frozen board text.
    scene
        .state
        .lock()
        .unwrap()
        .nets
        .iter_mut()
        .find(|n| n.name == "VCC")
        .unwrap()
        .code = Some(NetCode { value: 42 });
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "nets": ["GND"], "dry_run": false, "expected_plan_revision": rev_vcc}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");

    // Already-on-net item nudged even with frozen board text.
    let (_, plan_mix) = scene
        .call(
            TOOL,
            json!({"net": "ROW1", "uuids": [GND_TRACK_1, ROW1_VIA]}),
        )
        .await;
    nudge(scene.state.lock().unwrap().items.get_mut(ROW1_VIA).unwrap());
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "ROW1", "uuids": [GND_TRACK_1, ROW1_VIA], "dry_run": false,
                "expected_plan_revision": plan_mix["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// Board text, item, net-table, or UUID disappearance races inside the open
/// commit abort before `UpdateItems` is sent.
#[tokio::test]
async fn inside_commit_races_stop_before_update() {
    // Board text changes when the commit opens.
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene
        .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    scene.state.lock().unwrap().race = true;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "nets": ["GND"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.state.lock().unwrap().drops, 1);

    // Item moves inside the commit with board text frozen.
    let mut state = fixture();
    state.freeze_text = true;
    let scene = Scene::new(state).await;
    let (_, plan) = scene
        .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    scene.state.lock().unwrap().hidden_race = Some(GND_TRACK_1);
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "nets": ["GND"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));

    // Target net is renumbered or removed inside the commit with board text frozen.
    for new_code in [99, 0] {
        let mut state = fixture();
        state.freeze_text = true;
        let scene = Scene::new(state).await;
        let (_, plan) = scene
            .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
            .await;
        scene.state.lock().unwrap().change_net_on_commit = Some(("VCC".into(), new_code));
        let (error, body) = scene
            .call(
                TOOL,
                json!({"net": "VCC", "nets": ["GND"], "dry_run": false,
                    "expected_plan_revision": plan["plan_revision"]}),
            )
            .await;
        assert!(error, "code {new_code}: {body}");
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        assert_eq!(scene.writes(), (0, 0));
    }

    // Requested UUID disappears inside the commit -> plan_blocked naming it.
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene
        .call(TOOL, json!({"net": "VCC", "uuids": [GND_TRACK_1]}))
        .await;
    scene.state.lock().unwrap().vanish_on_commit = Some(GND_TRACK_1);
    let (error, body) = scene
        .call(
            TOOL,
            json!({"net": "VCC", "uuids": [GND_TRACK_1], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("no update was sent"), "{body}");
    assert_eq!(scene.writes(), (0, 0));
}

/// Lost replies before commit are `plan_blocked`, untyped `GetNets` is
/// `handler_error`, and lost reads inside the commit drop cleanly or become
/// `mutation_outcome_uncertain` when the drop or begin is unconfirmed.
#[tokio::test]
async fn read_and_commit_boundary_failures_classify_truthfully() {
    for setup in [
        Box::new(|s: &mut State| s.lost_first_read = true) as Box<dyn Fn(&mut State)>,
        Box::new(|s: &mut State| s.lost_nets_read = true),
        Box::new(|s: &mut State| s.lost_selection_read = true),
    ] {
        let mut state = fixture();
        setup(&mut state);
        let scene = Scene::new(state).await;
        let (error, body) = scene
            .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(scene.state.lock().unwrap().commits, 0);
    }

    let mut state = fixture();
    state.untyped_nets = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene
        .call(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(scene.state.lock().unwrap().commits, 0);

    for lost_nets in [false, true] {
        let mut state = fixture();
        if lost_nets {
            state.lost_nets_in_commit = true;
        } else {
            state.lost_read_in_commit = true;
        }
        let scene = Scene::new(state).await;
        let (_, error, body) = scene
            .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body.to_string().contains("no update was sent"), "{body}");
        assert_eq!(scene.state.lock().unwrap().drops, 1);
        assert_eq!(scene.writes(), (0, 0));
    }

    // Unconfirmed drop after pre-update read loss -> uncertain naming UUIDs.
    let mut state = fixture();
    state.lost_read_in_commit = true;
    state.unanswered_drop = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(body.to_string().contains("no update was sent"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(scene.writes(), (0, 0));

    // Unconfirmed BeginCommit -> uncertain naming UUIDs.
    let mut state = fixture();
    state.untyped_begin = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string().contains("commit state is unknown"),
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
}

/// Refused updates, applied-despite-refusal, unconfirmed drops, unacknowledged
/// publishes, and `IpcBatchRecovered` map to the right error kinds.
#[tokio::test]
async fn commit_failure_and_recovery_classifications() {
    // Refused update with drop confirmed and originals verified -> plan_blocked.
    let mut state = fixture();
    state.refuse = true;
    let scene = Scene::new(state).await;
    let before = scene.items();
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body.to_string().contains("original nets verified"),
        "{body}"
    );
    assert_eq!(scene.items(), before);

    // Refused update that still applied -> mutation_outcome_uncertain.
    let mut state = fixture();
    state.refuse_but_apply = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(scene.item_net(GND_TRACK_1), "VCC");

    // Refused update whose drop is unconfirmed -> mutation_outcome_uncertain.
    let mut state = fixture();
    state.refuse = true;
    state.unanswered_drop = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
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

    // Unacknowledged publish -> mutation_outcome_uncertain, no drop sent.
    let mut state = fixture();
    state.untyped_publish = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    {
        let s = scene.state.lock().unwrap();
        assert_eq!((s.commits, s.drops), (1, 0));
    }

    // Late-reply recovered rollback classifies as ipc_batch_recovered.
    let recovered = anyhow::Error::new(IpcBatchRecovered {
        commit_id: "c1".into(),
    });
    let result = classify_commit_transport_error(
        std::path::Path::new("board.kicad_pcb"),
        &[GND_TRACK_1.into()],
        true,
        &recovered,
    )
    .expect("IpcBatchRecovered must classify");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("ipc_batch_recovered")
    );
}

/// Post-commit readback failures, non-net property changes, and unexpected
/// changes to already-on-net items return `mutation_outcome_uncertain` without
/// attempting a blind restoration commit.
#[tokio::test]
async fn post_commit_readback_failure_and_unexpected_diffs_are_uncertain() {
    // Post-commit readback transport failure -> uncertain naming all selected UUIDs.
    let mut state = fixture();
    state.fail_post_commit_readback = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "ROW1", "uuids": [GND_TRACK_1, ROW1_TRACK]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, ROW1_TRACK]));
    assert_eq!(scene.state.lock().unwrap().commits, 1);

    // Non-net property changed on a changed item -> uncertain, no restore.
    let mut state = fixture();
    state.nudge_on_publish = Some(GND_TRACK_1);
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1]));
    assert_eq!(scene.state.lock().unwrap().commits, 1);

    // Already-on-net item changed during commit -> uncertain, no restore.
    let mut state = fixture();
    state.unlock_on_publish = Some(ROW1_VIA);
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "ROW1", "all": true}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([ROW1_VIA]));
    assert_eq!(scene.state.lock().unwrap().commits, 1);

    // Mixed non-net property mismatch and wrong-net override -> uncertain
    // naming both affected items, with no restoration commit.
    let mut state = fixture();
    state.nudge_on_publish = Some(GND_TRACK_1);
    state.override_net_on_publish = Some((GND_TRACK_2, "ROW1"));
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2]));
    assert_eq!(scene.state.lock().unwrap().commits, 1);
}

/// No-op apply against an unresolved staged commit is blocked with
/// `ipc_outcome_unknown`, zero writes, and no issue report.
#[tokio::test]
async fn noop_apply_with_unresolved_staged_commit_is_ipc_outcome_unknown() {
    let mut state = fixture();
    state.busy_drop = true;
    let scene = Scene::new(state).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    leave_busy_drop(&scene._server, &scene.path);
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "ROW1", "uuids": [ROW1_TRACK]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    assert_eq!(body["uuids"], json!([ROW1_TRACK]));
    assert_eq!(body["outcome"]["retry"]["safe"], false);
    assert_eq!(scene.writes(), (0, 0));
    assert!(reporter.captured().is_empty());
}

/// When KiCad stores a changed item on another net (or no net) while keeping
/// every other property intact, the batch is restored to its original nets in
/// a second verified commit and refused as `plan_blocked` with no issue report.
#[tokio::test]
async fn kicad_net_override_restores_originals_and_refuses_plan_blocked() {
    for (override_net, expected_label) in [("ROW1", "'ROW1'"), ("", "no net")] {
        let mut state = fixture();
        state.override_net_on_publish = Some((GND_TRACK_1, override_net));
        let scene = Scene::new(state).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let before = scene.items();

        let (_, error, body) = scene
            .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
            .await;
        assert!(error, "{override_net}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        let text = body.to_string();
        assert!(text.contains(GND_TRACK_1), "{body}");
        assert!(!text.contains(GND_TRACK_2), "{body}");
        assert!(text.contains(expected_label), "{body}");
        assert!(text.contains("restored the batch"), "{body}");
        assert!(
            reporter.captured().is_empty(),
            "plan_blocked must not capture"
        );
        {
            let s = scene.state.lock().unwrap();
            assert_eq!((s.commits, s.updates), (2, 2));
        }
        for (id, item) in &before {
            assert_eq!(scene.item_net(id), item.net(), "{id}");
            assert_eq!(
                scene.items()[id].with_net(None),
                item.with_net(None),
                "{id}"
            );
        }
    }
}

/// If restoring after a KiCad net override fails, cannot be verified, or sees
/// a concurrent edit before restoration, the result is
/// `mutation_outcome_uncertain` naming the target UUIDs.
#[tokio::test]
async fn failed_or_unverified_net_override_restoration_is_uncertain() {
    // Case A: restoration commit's UpdateItems is refused.
    let mut state = fixture();
    state.override_net_on_publish = Some((GND_TRACK_1, "ROW1"));
    state.fail_nth_update = Some(2);
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(body.to_string().contains("restoration failed"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));

    // Case B: restoration commit is acknowledged but ignored, so readback does not match originals.
    let mut state = fixture();
    state.override_net_on_publish = Some((GND_TRACK_1, "ROW1"));
    state.ignore_nth_update = Some(2);
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string()
            .contains("restoration could not be verified"),
        "{body}"
    );
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));

    // Case C: an item moves before restoration begins -> restore aborts before sending UpdateItems.
    let mut state = fixture();
    state.override_net_on_publish = Some((GND_TRACK_1, "ROW1"));
    state.nudge_on_restore_commit = Some(GND_TRACK_1);
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string()
            .contains("routing items changed before restoration"),
        "{body}"
    );
    assert_eq!(scene.writes(), (1, 0));
    assert_eq!(scene.state.lock().unwrap().drops, 1);
}

type ReadBackHook = std::sync::Arc<dyn Fn() + Send + Sync>;

static BEFORE_SETTLED_READ_HOOKS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, ReadBackHook>>,
> = std::sync::OnceLock::new();

pub(super) fn before_settled_read_back(path: &std::path::Path) {
    let hook = BEFORE_SETTLED_READ_HOOKS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .cloned();
    if let Some(hook) = hook {
        hook();
    }
}

struct BeforeSettledReadGuard(std::path::PathBuf);

impl BeforeSettledReadGuard {
    fn install(path: &std::path::Path, hook: impl Fn() + Send + Sync + 'static) -> Self {
        BEFORE_SETTLED_READ_HOOKS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_path_buf(), std::sync::Arc::new(hook));
        Self(path.to_path_buf())
    }
}

impl Drop for BeforeSettledReadGuard {
    fn drop(&mut self) {
        if let Some(map) = BEFORE_SETTLED_READ_HOOKS.get() {
            map.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&self.0);
        }
    }
}

fn inject_unresolved_commit_on_nth_read(
    scene: &Scene,
    trigger_on: usize,
) -> BeforeSettledReadGuard {
    let addr = scene._server.address().to_string();
    let board = scene.path.clone();
    let state = scene.state.clone();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    BeforeSettledReadGuard::install(&scene.path, move || {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == trigger_on {
            state.lock().unwrap().busy_drop = true;
            let other = copperpour_ipc::client::KiCadIpcClient::new(&addr);
            other.find_open_board(&board).unwrap();
            let err = other
                .run_commit::<()>("concurrent", |_| anyhow::bail!("refused"))
                .unwrap_err();
            assert!(
                err.is::<copperpour_ipc::client::IpcOutcomeUnknown>(),
                "{err:#}"
            );
        }
    })
}

/// A concurrent unresolved commit opened after `EndCommit` marks the
/// subsequent verification readback as staged; post-commit, failed-commit, and
/// post-restoration readbacks must refuse to certify settled state and return
/// `mutation_outcome_uncertain`.
#[tokio::test]
async fn staged_post_commit_failed_commit_and_restoration_readbacks_are_uncertain() {
    // Post-commit verification sees staged state -> mutation_outcome_uncertain.
    let scene = Scene::new(fixture()).await;
    let _guard = inject_unresolved_commit_on_nth_read(&scene, 1);
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(body.to_string().contains("staged changes"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    drop(_guard);

    // Failed-commit original-nets check sees staged state -> uncertain, not
    // plan_blocked, and preserves the staged-read error details.
    let mut state = fixture();
    state.refuse = true;
    let scene = Scene::new(state).await;
    let _guard = inject_unresolved_commit_on_nth_read(&scene, 1);
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"net": "VCC", "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let text = body.to_string();
    assert!(
        text.contains("original nets could not be verified"),
        "{body}"
    );
    assert!(text.contains("staged changes"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    drop(_guard);

    // Post-restoration verification sees staged state -> uncertain, preserves
    // the staged-read error details, and lists the full unverified selection
    // (including already-on-net items).
    let mut state = fixture();
    state.override_net_on_publish = Some((GND_TRACK_1, "VCC"));
    let scene = Scene::new(state).await;
    let _guard = inject_unresolved_commit_on_nth_read(&scene, 2);
    let (_, error, body) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "ROW1", "uuids": [GND_TRACK_1, ROW1_TRACK]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let text = body.to_string();
    assert!(text.contains("restoration could not be verified"), "{body}");
    assert!(text.contains("staged changes"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, ROW1_TRACK]));
    drop(_guard);

    // Post-restoration verification succeeds as a read but an already-on-net
    // item changed after the first readback -> uncertain naming that item.
    let mut state = fixture();
    state.override_net_on_publish = Some((GND_TRACK_1, "VCC"));
    let scene = Scene::new(state).await;
    let hook_state = scene.state.clone();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let _guard = BeforeSettledReadGuard::install(&scene.path, move || {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == 2 {
            let mut s = hook_state.lock().unwrap();
            let item = s.items.get_mut(ROW1_TRACK).unwrap();
            *item = item.with_locked(LockedState::LsLocked);
        }
    });
    let (_, error, body) = scene
        .plan_and_apply(
            TOOL,
            json!({"net": "ROW1", "uuids": [GND_TRACK_1, ROW1_TRACK]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string()
            .contains("restoration could not be verified"),
        "{body}"
    );
    assert_eq!(body["uuids"], json!([ROW1_TRACK]));
}

#[tokio::test]
async fn renetting_a_via_whose_teardrop_settings_would_be_erased_is_refused() {
    Scene::refuses_to_erase_teardrops(TOOL, json!({"net": "VCC"})).await;
}

#[tokio::test]
async fn vias_a_stitching_area_generated_are_not_renetted() {
    Scene::keeps_generated_vias(TOOL, json!({"net": "VCC"})).await;
}

#[tokio::test]
async fn a_free_via_this_kicad_resets_is_named() {
    Scene::names_the_free_via_it_resets(TOOL, json!({"net": "VCC"})).await;
}
