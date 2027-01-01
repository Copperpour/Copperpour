//! Served-dispatch checks of `set_routing_lock` against the fake KiCad in
//! `pcb_routing_items_tests` (two GND tracks, a ROW1 track and arc, a GND via
//! and a locked ROW1 via).
use super::super::pcb_routing_items::Item;
use super::super::pcb_routing_items::tests::*;
use copperpour_ipc::proto::kiapi::board::types::Group;
use copperpour_ipc::proto::kiapi::common::types::{Kiid, LockedState};
use serde_json::{Value, json};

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
        let mut expected = item.clone();
        if [ROW1_TRACK, ROW1_ARC].contains(&id.as_str()) {
            // Set here field by field, not with the tool's own helper, so a
            // helper that also changed geometry would fail this.
            let locked = LockedState::LsLocked as i32;
            match &mut expected {
                Item::Track(track) => track.locked = locked,
                Item::Arc(arc) => arc.locked = locked,
                Item::Via(via) => via.locked = locked,
            }
        }
        assert_eq!(after[id], expected, "{id}");
    }
    let Item::Arc(arc) = &after[ROW1_ARC] else {
        panic!("{ROW1_ARC} is no longer an arc");
    };
    assert_eq!(
        arc.mid.as_ref().map(|mid| (mid.x_nm, mid.y_nm)),
        Some((45_000_000, 12_000_000))
    );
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

fn group(id: &str, locked: LockedState, items: &[&str]) -> Group {
    let kiid = |value: &str| Kiid {
        value: value.into(),
    };
    Group {
        id: Some(kiid(id)),
        name: id.into(),
        items: items.iter().map(|item| kiid(item)).collect(),
        locked: locked as i32,
        ..Default::default()
    }
}

/// The reason `args` is refused for, as a dry run and as an apply, with no
/// commit opened.
async fn refused_reason(scene: &Scene, mut args: Value) -> String {
    let (error, plan) = scene.call(TOOL, args.clone()).await;
    assert!(error, "{plan}");
    assert_eq!(plan["error"]["kind"], "plan_blocked", "{plan}");
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = json!("0");
    let (error, apply) = scene.call(TOOL, args).await;
    assert!(error, "{apply}");
    assert_eq!(apply["error"], plan["error"], "{apply}");
    assert_eq!(scene.state.lock().unwrap().commits, 0);
    assert_eq!(plan["error"]["reasons"].as_array().unwrap().len(), 1);
    plan["error"]["reasons"][0].as_str().unwrap().into()
}

/// KiCad keeps every item of a locked group locked, also through a group inside
/// it, which it then reports locked too. Unlocking one is refused and names the
/// outermost locked group (#2182). Locking it, and unlocking items outside it, still work.
#[tokio::test]
async fn unlocking_an_item_in_a_locked_group_is_refused() {
    let (locked, unlocked) = (LockedState::LsLocked, LockedState::LsUnlocked);
    for groups in [
        vec![group("HOLDER", locked, &[ROW1_TRACK])],
        vec![
            group("HOLDER", locked, &["INNER"]),
            group("INNER", locked, &[ROW1_TRACK]),
        ],
        vec![
            group("OUTER", unlocked, &["HOLDER"]),
            group("HOLDER", locked, &[ROW1_TRACK]),
        ],
        // A group listed in itself still holds the item.
        vec![group("HOLDER", locked, &["HOLDER", ROW1_TRACK])],
    ] {
        let mut state = fixture();
        state.set_lock(ROW1_TRACK, locked);
        state.groups = groups;
        let scene = Scene::new(state).await;
        assert_eq!(
            refused_reason(&scene, json!({"locked": false, "nets": ["ROW1"]})).await,
            format!(
                "group 'HOLDER' (HOLDER) is locked and holds {ROW1_TRACK}; \
                 unlock the group in KiCad first"
            )
        );
        for args in [
            json!({"locked": true, "nets": ["ROW1"]}),
            json!({"locked": false, "uuids": [ROW1_VIA]}),
        ] {
            let (_, error, done) = scene.plan_and_apply(TOOL, args).await;
            assert!(!error, "{done}");
        }
        assert!(!scene.locked(ROW1_VIA) && scene.locked(ROW1_TRACK));
    }
}

/// An unlocked group does not hold its members' locks.
#[tokio::test]
async fn a_locked_item_in_an_unlocked_group_unlocks() {
    let mut state = fixture();
    state.groups = vec![group("FREE", LockedState::LsUnlocked, &[ROW1_VIA])];
    let scene = Scene::new(state).await;
    let args = json!({"locked": false, "uuids": [ROW1_VIA]});
    let (_, error, done) = scene.plan_and_apply(TOOL, args).await;
    assert!(!error, "{done}");
    assert!(!scene.locked(ROW1_VIA));
}

/// A group reply KiCad never sends is a failure, as for the routing reply, not
/// a board without groups: nothing is unlocked.
#[tokio::test]
async fn unlocking_fails_when_the_groups_cannot_be_read() {
    let mut state = fixture();
    state.untyped_groups = true;
    let scene = Scene::new(state).await;
    let args = json!({"locked": false, "uuids": [ROW1_VIA]});
    let (error, body) = scene.call(TOOL, args).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body.to_string().contains("no GetItems response payload"),
        "{body}"
    );
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// KiCad before 10.0.7 does not report a group's lock, so nothing shows that
/// the unlock would hold.
#[tokio::test]
async fn unlocking_is_refused_when_the_group_lock_is_not_reported() {
    let args = json!({"locked": false, "uuids": [ROW1_VIA]});
    let mut state = fixture();
    state.groups = vec![group("OLD", LockedState::LsUnknown, &[ROW1_VIA])];
    let reason = refused_reason(&Scene::new(state).await, args).await;
    assert_eq!(
        reason,
        format!(
            "group 'OLD' (OLD) holds {ROW1_VIA}, and this KiCad version does not report \
             whether a group is locked; KiCad 10.0.7 or newer does"
        )
    );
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

    // GND has no arc but does have routing, so it is not named.
    let (error, plan) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["GND", "ROW9"], "item_types": ["arc"]}),
        )
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["nets_without_routing"], json!(["ROW9"]));
    assert_eq!(plan["changed_count"], 0);
}

/// `limit` bounds only the listed UUIDs: `changed_count` and `changed` count
/// every changed item, and the plan applies, every item changed, under
/// another limit.
#[tokio::test]
async fn limit_bounds_only_the_listed_uuids() {
    let scene = Scene::new(fixture()).await;
    let (error, plan) = scene.call(TOOL, json!({"locked": true, "all": true})).await;
    assert!(!error, "{plan}");
    assert_eq!(
        plan["changed_uuids"],
        json!([GND_TRACK_1, GND_TRACK_2, ROW1_TRACK, ROW1_ARC, GND_VIA])
    );
    assert_eq!(plan["changed_shown"], 5, "{plan}");
    assert_eq!(plan["changed_truncated"], false);

    let (error, plan) = scene
        .call(TOOL, json!({"locked": true, "all": true, "limit": 1}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 5, "{plan}");
    assert_eq!(plan["changed"], json!({"arc": 1, "track": 3, "via": 1}));
    assert_eq!(plan["changed_uuids"], json!([GND_TRACK_1]));
    assert_eq!(plan["changed_shown"], 1);
    assert_eq!(plan["changed_truncated"], true);

    let (error, done) = scene
        .call(
            TOOL,
            json!({"locked": true, "all": true, "limit": 0, "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(!error, "{done}");
    assert_eq!(done["changed_count"], 5, "{done}");
    assert_eq!(done["changed_uuids"], json!([]));
    assert_eq!(done["changed_truncated"], true);
    assert_eq!(scene.writes(), (1, 0));
    for id in scene.items().keys() {
        assert!(scene.locked(id), "{id}");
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
    let (error, plan) = scene.call(TOOL, json!({"locked": true, "all": true})).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 55, "{plan}");
    assert_eq!(plan["changed_shown"], 50);
    assert_eq!(plan["changed_truncated"], true);
    assert_eq!(plan["changed_uuids"].as_array().map(Vec::len), Some(50));
}

/// Apply needs the dry run's revision; a revision from another board state,
/// for the opposite lock state or for a smaller selection is stale and sends
/// nothing.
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

    // Adding an item that is already locked would write nothing more, but it
    // is not the selection the dry run showed.
    let (_, one) = scene
        .call(TOOL, json!({"locked": true, "uuids": [ROW1_TRACK]}))
        .await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "uuids": [ROW1_TRACK, ROW1_VIA], "dry_run": false,
                "expected_plan_revision": one["plan_revision"]}),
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
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was written")
    );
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

/// The item recheck inside the commit stands on its own. The double keeps the
/// board text as first read, so only the items show the change: a planned
/// item moved when the commit opens still stops the update.
#[tokio::test]
async fn an_item_change_inside_the_commit_sends_no_update_without_the_board_text() {
    let mut state = fixture();
    state.freeze_text = true;
    let scene = Scene::new(state).await;
    let (_, plan) = scene.call(TOOL, json!({"locked": true, "all": true})).await;
    scene.state.lock().unwrap().hidden_race = Some(GND_TRACK_1);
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

/// Items already in the requested state are part of the revision, so a
/// change to one after the dry run is stale even though it would not be sent.
/// The double keeps the board text as first read, so only the items show the
/// change.
#[tokio::test]
async fn a_change_to_an_item_already_in_the_state_is_stale() {
    let mut state = fixture();
    state.freeze_text = true;
    let scene = Scene::new(state).await;
    let (_, plan) = scene
        .call(TOOL, json!({"locked": true, "nets": ["ROW1"]}))
        .await;
    assert_eq!(plan["already_in_state_count"], 1, "{plan}");
    nudge(scene.state.lock().unwrap().items.get_mut(ROW1_VIA).unwrap());
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["ROW1"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.state.lock().unwrap().commits, 0);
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

/// A refused update that KiCad applied all the same, and did not undo on the
/// drop, is mutation_outcome_uncertain naming the UUIDs, never plan_blocked.
#[tokio::test]
async fn a_refused_update_that_applied_is_uncertain() {
    let mut state = fixture();
    state.refuse_but_apply = true;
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
    assert_eq!(scene.state.lock().unwrap().drops, 1);
    assert!(scene.locked(GND_TRACK_1));
}

/// A publish KiCad answers without an `EndCommitResponse` may have landed: it
/// is mutation_outcome_uncertain, and no drop is sent to undo it.
#[tokio::test]
async fn an_unacknowledged_publish_is_uncertain_and_not_rolled_back() {
    let mut state = fixture();
    state.untyped_publish = true;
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
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops), (1, 0));
    drop(state);
    assert!(scene.locked(GND_TRACK_1) && scene.locked(GND_VIA));
}

/// A board read inside the commit that gets no usable reply sends no update:
/// the commit is dropped and, once KiCad confirms the drop, the request is
/// refused. Without that confirmation the commit may still be open, which is
/// mutation_outcome_uncertain.
#[tokio::test]
async fn a_lost_read_inside_the_commit_drops_it() {
    let mut state = fixture();
    state.lost_read_in_commit = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("no update was sent"), "{body}");
    assert_eq!(scene.state.lock().unwrap().drops, 1);
    assert_eq!(scene.writes(), (0, 0));

    let mut state = fixture();
    state.lost_read_in_commit = true;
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
        body.to_string().contains("commit state is unknown"),
        "{body}"
    );
    assert!(body.to_string().contains("may still be open"), "{body}");
    assert_eq!(body["uuids"], json!([GND_TRACK_1, GND_TRACK_2, GND_VIA]));
    assert_eq!(scene.writes(), (0, 0));
}

/// Items already in the requested state are read back after the commit too:
/// one unlocked by a concurrent edit makes the result
/// mutation_outcome_uncertain, naming only that item.
#[tokio::test]
async fn an_unchanged_item_that_differs_after_the_commit_is_uncertain() {
    let mut state = fixture();
    state.unlock_on_publish = Some(ROW1_VIA);
    let scene = Scene::new(state).await;
    let (plan, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["ROW1"]}))
        .await;
    assert_eq!(plan["already_in_state_count"], 1, "{plan}");
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["uuids"], json!([ROW1_VIA]));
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

/// The revision binds the request's selector and kinds, not only what they
/// select: a net added that selects nothing is stale, while a reordered list
/// and the default kinds spelt out are the same request.
#[tokio::test]
async fn the_revision_is_bound_to_the_request() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene
        .call(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["GND", "GND_TYPO"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));

    let (_, plan) = scene
        .call(TOOL, json!({"locked": true, "nets": ["ROW1", "GND"]}))
        .await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"locked": true, "nets": ["GND", "ROW1"],
                "item_types": ["via", "arc", "track"], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(!error, "{body}");
    assert_eq!(body["changed_count"], 5, "{body}");
}

/// A first board read that gets no usable reply, before any commit, sent
/// nothing: it is refused (plan_blocked), not reported as an uncertain write.
#[tokio::test]
async fn a_lost_first_read_is_refused_with_nothing_sent() {
    let mut state = fixture();
    state.lost_first_read = true;
    let scene = Scene::new(state).await;
    let (error, body) = scene
        .call(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("nothing was sent"), "{body}");
    assert_eq!(body["outcome"]["retry"]["safe"], true, "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.updates), (0, 0));
}

/// A lost reply to the selection read, before any commit, sent nothing: it
/// is refused (plan_blocked), not reported as an uncertain write. `nets`
/// reads with `GetItems`, `uuids` with `GetItemsById`.
#[tokio::test]
async fn a_lost_selection_read_is_refused_with_nothing_sent() {
    for args in [
        json!({"locked": true, "nets": ["GND"]}),
        json!({"locked": true, "uuids": [GND_TRACK_1]}),
    ] {
        let mut state = fixture();
        state.lost_selection_read = true;
        let scene = Scene::new(state).await;
        let (error, body) = scene.call(TOOL, args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{args}: {body}");
        assert!(
            body.to_string().contains("nothing was sent"),
            "{args}: {body}"
        );
        assert_eq!(body["outcome"]["retry"]["safe"], true, "{args}: {body}");
        let state = scene.state.lock().unwrap();
        assert_eq!((state.commits, state.updates), (0, 0), "{args}");
    }
}

/// A board text read inside the commit whose reply names another board sends
/// no update: the commit is dropped and the request refused.
#[tokio::test]
async fn a_board_text_naming_another_board_inside_the_commit_sends_no_update() {
    let mut state = fixture();
    state.other_board_text_inside = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("no update was sent"), "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops, state.updates), (1, 1, 0));
    drop(state);
    assert!(!scene.locked(GND_TRACK_1));
}

/// A lost `BeginCommit` reply leaves no commit id to drop. No update was
/// sent, but KiCad may hold the commit open, so the outcome is uncertain and
/// the reason names both replies it could have been.
#[tokio::test]
async fn a_lost_begin_commit_reply_is_uncertain_with_no_update_sent() {
    let mut state = fixture();
    state.untyped_begin = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene
        .plan_and_apply(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let text = body.to_string();
    assert!(text.contains("no update was sent"), "{body}");
    assert!(
        text.contains("no reply to BeginCommit or to the drop"),
        "{body}"
    );
    assert!(text.contains("may still be open"), "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops, state.updates), (1, 0, 0));
}

/// Run only against a running KiCad holding a disposable copy of
/// tests/fixtures/specctra_two_resistors_locked.kicad_pcb (one GND track and
/// one through via, no arcs), never a user's design. It unlocks every routing
/// item and shows `export_specctra_dsn` refusing the board, locks them with
/// this tool, and exports again: the manifest must count every locked track
/// and via, which it reads from the board text KiCad saves. With
/// FREEROUTING_JAR set it also routes the DSN and applies the SES, then checks
/// that the locked items are still on the board and locked. The output files
/// are kept and their folder printed.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_ROUTING_BOARD=... [FREEROUTING_JAR=...]
/// cargo test -p copperpour-tools-pcb --locked --features freerouting live_routing_lock_round_trip -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a running KiCad GUI with its IPC API enabled and a disposable board"]
async fn live_routing_lock_round_trip() {
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_ROUTING_BOARD")
            .expect("name a disposable open board, never a user's design"),
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET"),
        kicad_cli: std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into()),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let out = tempfile::tempdir().unwrap().keep();
    eprintln!("LIVE_OUTPUT: {}", out.display());
    let call = |name: &'static str, mut args: Value| {
        if name != "route_specctra_dsn" {
            args["board"] = json!(path);
        }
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
            eprintln!("LIVE {name}: error={} {body}", result["isError"] == true);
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
    let export = |stem: &'static str| {
        let call = &call;
        let dsn = out.join(format!("{stem}.dsn"));
        let manifest = out.join(format!("{stem}.dsn.copperpour.json"));
        async move {
            let (error, body) = call(
                "export_specctra_dsn",
                json!({"output": dsn, "manifest_output_path": manifest,
                    "native_bridge_mode": "disable"}),
            )
            .await;
            (error, body, dsn, manifest)
        }
    };

    // Unlocked routing: the export refuses the board.
    apply(TOOL, json!({"locked": false, "all": true})).await;
    let (_, again) = call(TOOL, json!({"locked": false, "all": true})).await;
    assert_eq!(again["changed_count"], 0, "{again}");
    let (error, body, _, _) = export("unlocked").await;
    assert!(error, "an unlocked board exported: {body}");
    assert!(body.to_string().contains("not locked"), "{body}");

    // Locked by this tool: the export keeps every track and via as fixed.
    let (plan, done) = apply(TOOL, json!({"locked": true, "all": true})).await;
    assert!(plan["changed"].get("arc").is_none(), "{plan}");
    let tracks = plan["changed"]["track"].as_u64().unwrap();
    let vias = plan["changed"]["via"].as_u64().unwrap();
    assert!(tracks > 0 && vias > 0, "{plan}");
    assert_eq!(done["changed_count"], tracks + vias, "{done}");
    let (error, body, dsn, manifest) = export("locked").await;
    assert!(!error, "{body}");
    let written: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    let profile = &written["supported_profile"];
    assert_eq!(profile["locked_track_count"], tracks, "{profile}");
    assert_eq!(profile["locked_via_count"], vias, "{profile}");
    eprintln!("LIVE_MANIFEST: locked_track_count={tracks} locked_via_count={vias}");

    let Ok(jar) = std::env::var("FREEROUTING_JAR") else {
        eprintln!("LIVE: FREEROUTING_JAR unset; route and SES apply skipped");
        return;
    };
    let ses = out.join("locked.ses");
    let (error, body) = call(
        "route_specctra_dsn",
        json!({"dsn_path": dsn, "ses_output_path": ses, "jar_path": jar,
            "max_passes": 20, "optimizer_enabled": false}),
    )
    .await;
    assert!(!error, "{body}");
    let (error, body) = call(
        "apply_specctra_ses",
        json!({"ses_path": ses, "manifest_path": manifest,
            "candidate_output_path": out.join("locked.freerouted.kicad_pcb")}),
    )
    .await;
    assert!(!error, "{body}");
    assert!(body["created_count"].as_u64().unwrap_or(0) > 0, "{body}");
    // The fixed copper is still there, by UUID, and still locked.
    let (error, kept) = call(
        TOOL,
        json!({"locked": true, "uuids": plan["changed_uuids"].clone()}),
    )
    .await;
    assert!(!error, "{kept}");
    assert_eq!(kept["changed_count"], 0, "{kept}");
    assert_eq!(kept["already_in_state_count"], tracks + vias, "{kept}");
    eprintln!(
        "LIVE_SES: created_count={} kept_locked={}",
        body["created_count"],
        tracks + vias
    );
}

static BEFORE_COMMIT_BARRIERS: std::sync::OnceLock<
    std::sync::Mutex<
        std::collections::HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Barrier>>,
    >,
> = std::sync::OnceLock::new();

pub(super) fn wait_before_commit(path: &std::path::Path) {
    let barrier = BEFORE_COMMIT_BARRIERS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .cloned();
    if let Some(barrier) = barrier {
        barrier.wait();
    }
}

struct BeforeCommitBarrierGuard(std::path::PathBuf);

impl BeforeCommitBarrierGuard {
    fn install(path: &std::path::Path, parties: usize) -> Self {
        BEFORE_COMMIT_BARRIERS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                path.to_path_buf(),
                std::sync::Arc::new(std::sync::Barrier::new(parties)),
            );
        Self(path.to_path_buf())
    }
}

impl Drop for BeforeCommitBarrierGuard {
    fn drop(&mut self) {
        if let Some(map) = BEFORE_COMMIT_BARRIERS.get() {
            map.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&self.0);
        }
    }
}

/// Two overlapping `set_routing_lock` applies dispatched concurrently through
/// `McpHandler::handle_message` (as Streamable HTTP runs them) serialize on the
/// endpoint gate: both pass their pre-commit revision check before either opens
/// a commit, then the first publishes only its own items and the second waits
/// for the commit to close and refuses inside its own commit as `stale_target`
/// (dropping its commit) instead of colliding on KiCad's single-open-commit
/// limit or mixing items.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_served_apply_calls_serialize_without_mixing_commits() {
    let mut initial = fixture();
    initial.delay_first_update_ms = 80;
    let scene = Scene::new(initial).await;

    let (err1, plan_row1) = scene
        .call(TOOL, json!({"locked": true, "nets": ["ROW1"]}))
        .await;
    assert!(!err1, "{plan_row1}");
    let (err2, plan_gnd) = scene
        .call(TOOL, json!({"locked": true, "nets": ["GND"]}))
        .await;
    assert!(!err2, "{plan_gnd}");

    let apply_row1 = json!({
        "locked": true,
        "nets": ["ROW1"],
        "dry_run": false,
        "expected_plan_revision": plan_row1["plan_revision"],
    });
    let apply_gnd = json!({
        "locked": true,
        "nets": ["GND"],
        "dry_run": false,
        "expected_plan_revision": plan_gnd["plan_revision"],
    });

    // Synchronize both applies right after their pre-commit revision checks so
    // neither can refuse early before reaching the endpoint commit gate.
    let _barrier = BeforeCommitBarrierGuard::install(&scene.path, 2);
    let (res_row1, res_gnd) =
        tokio::join!(scene.call(TOOL, apply_row1), scene.call(TOOL, apply_gnd));

    let (winner, loser, expected_uuids) = if !res_row1.0 {
        (
            res_row1.1,
            res_gnd,
            vec![ROW1_TRACK.to_string(), ROW1_ARC.to_string()],
        )
    } else {
        (
            res_gnd.1,
            res_row1,
            vec![
                GND_TRACK_1.to_string(),
                GND_TRACK_2.to_string(),
                GND_VIA.to_string(),
            ],
        )
    };
    assert_eq!(winner["outcome"]["status"], "complete", "{winner}");
    assert!(
        loser.0,
        "second concurrent apply should be stale: {:?}",
        loser.1
    );
    assert_eq!(
        loser.1["error"]["kind"], "stale_target",
        "second call must wait and see stale_target, not collide: {}",
        loser.1
    );

    let state = scene.state.lock().unwrap();
    assert_eq!(
        state.published_batches.len(),
        1,
        "exactly one commit should publish: {:?}",
        state.published_batches
    );
    assert_eq!(
        state.drops, 1,
        "second apply must refuse inside its commit after waiting, not at the pre-check"
    );
    let mut published = state.published_batches[0].clone();
    published.sort();
    let mut expected = expected_uuids;
    expected.sort();
    assert_eq!(
        published, expected,
        "published commit must contain only winner's items"
    );
}

#[tokio::test]
async fn locking_a_via_whose_teardrop_settings_would_be_erased_is_refused() {
    Scene::refuses_to_erase_teardrops(TOOL, json!({"locked": true})).await;
}

#[tokio::test]
async fn a_free_via_this_kicad_resets_is_named() {
    Scene::names_the_free_via_it_resets(TOOL, json!({"locked": true})).await;
}
