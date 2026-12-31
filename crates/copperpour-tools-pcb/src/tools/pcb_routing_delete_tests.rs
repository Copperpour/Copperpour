//! Served-dispatch checks of `delete_routing` against the fake KiCad in
//! `pcb_routing_items_tests` (two GND tracks, a ROW1 track and arc, KiCad's
//! GND via and a locked ROW1 via).
use super::super::pcb_routing_items::Item;
use super::super::pcb_routing_items::tests::*;
use copperpour_ipc::proto::kiapi::board::types::{BoardLayer, PadStackType, ViaType};
use copperpour_ipc::proto::kiapi::common::types::{Kiid, LockedState, Vector2};
use serde_json::{Value, json};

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
            "arcs": [],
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

const MICRO_VIA: &str = "b0000000-0000-4000-8000-000000000001";
const BLIND_VIA: &str = "b0000000-0000-4000-8000-000000000002";
const OLD_BURIED_VIA: &str = "b0000000-0000-4000-8000-000000000003";
const OLD_BLIND_VIA: &str = "b0000000-0000-4000-8000-000000000004";
const LAYERED_VIA: &str = "b0000000-0000-4000-8000-000000000005";
const LOOSE_TRACK: &str = "b0000000-0000-4000-8000-000000000006";
const LOOSE_VIA: &str = "b0000000-0000-4000-8000-000000000007";
const UNTYPED_VIA: &str = "b0000000-0000-4000-8000-000000000008";
const BURIED_VIA: &str = "b0000000-0000-4000-8000-000000000009";
const OLD_THROUGH_VIA: &str = "b0000000-0000-4000-8000-00000000000a";
const LOOSE_ARC: &str = "b0000000-0000-4000-8000-00000000000b";

/// KiCad's GND via, moved to x mm on y = 60 and given `uuid`.
fn gnd_via(uuid: &str, x_mm: i64) -> copperpour_ipc::proto::kiapi::board::types::Via {
    let mut via = captured_via(uuid, LockedState::LsUnlocked);
    via.position = Some(Vector2 {
        x_nm: x_mm * 1_000_000,
        y_nm: 60_000_000,
    });
    via
}

/// The ROW1 arc given `uuid`, its middle moved onto the line between its ends.
fn straight_arc(uuid: &str) -> Item {
    let mut item = fixture().items[ROW1_ARC].clone();
    if let Item::Arc(arc) = &mut item {
        arc.id = Some(Kiid { value: uuid.into() });
        arc.mid.as_mut().unwrap().y_nm = arc.start.unwrap().y_nm;
    }
    item
}

fn insert(state: &mut State, item: Item) {
    state.items.insert(item.id().unwrap().to_string(), item);
}

/// The restore plan's rows as apply_copper would check them before writing.
fn apply_copper_faults(plan: &Value) -> Vec<String> {
    let mut restore = plan["restore_plan"].clone();
    restore["board"] = json!("/board.kicad_pcb");
    super::super::pcb_copper_apply::request_faults(&restore)
}

/// A blind, buried or micro via comes back with its type and span, named as
/// apply_copper checks them. A via saved before KiCad 10 is VT_BLIND_BURIED
/// either way, so its ends decide: buried when neither is F.Cu or B.Cu,
/// blind when one is, and through, with no type or span, when both are.
#[tokio::test]
async fn the_restore_plan_keeps_each_vias_type_and_span() {
    use BoardLayer::{BlBCu, BlFCu, BlIn1Cu, BlIn2Cu};
    let mut state = fixture();
    for (uuid, kind, start, end, x) in [
        (MICRO_VIA, ViaType::VtMicro, BlFCu, BlIn1Cu, 110),
        (BLIND_VIA, ViaType::VtBlind, BlFCu, BlIn2Cu, 120),
        (
            OLD_BURIED_VIA,
            ViaType::VtBlindBuried,
            BlIn1Cu,
            BlIn2Cu,
            130,
        ),
        (OLD_BLIND_VIA, ViaType::VtBlindBuried, BlIn2Cu, BlBCu, 140),
        (BURIED_VIA, ViaType::VtBuried, BlIn1Cu, BlIn2Cu, 150),
        (OLD_THROUGH_VIA, ViaType::VtBlindBuried, BlFCu, BlBCu, 160),
    ] {
        let mut via = gnd_via(uuid, x);
        via.r#type = kind as i32;
        let drill = via.pad_stack.as_mut().unwrap().drill.as_mut().unwrap();
        drill.start_layer = start as i32;
        drill.end_layer = end as i32;
        insert(&mut state, Item::Via(Box::new(via)));
    }
    let scene = Scene::new(state).await;
    let (error, plan) = scene.call(TOOL, json!({"nets": ["GND"]})).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["not_restorable"], json!([]), "{plan}");
    let row = |x: f64| {
        plan["restore_plan"]["vias"]
            .as_array()
            .unwrap()
            .iter()
            .find(|via| via["position"]["x"] == x)
            .map(|via| {
                (
                    via["via_type"].clone(),
                    via["start_layer"].clone(),
                    via["end_layer"].clone(),
                )
            })
            .unwrap()
    };
    assert_eq!(row(105.0), (Value::Null, Value::Null, Value::Null));
    assert_eq!(row(110.0), (json!("micro"), json!("F.Cu"), json!("In1.Cu")));
    assert_eq!(row(120.0), (json!("blind"), json!("F.Cu"), json!("In2.Cu")));
    assert_eq!(
        row(130.0),
        (json!("buried"), json!("In1.Cu"), json!("In2.Cu"))
    );
    assert_eq!(row(140.0), (json!("blind"), json!("In2.Cu"), json!("B.Cu")));
    assert_eq!(
        row(150.0),
        (json!("buried"), json!("In1.Cu"), json!("In2.Cu"))
    );
    assert_eq!(row(160.0), (Value::Null, Value::Null, Value::Null));
    assert_eq!(apply_copper_faults(&plan), Vec::<String>::new(), "{plan}");
}

/// A via whose copper differs by layer can't be recreated by apply_copper,
/// which makes one size on every layer, and neither can a via of unknown
/// type, whose span apply_copper can't be told: both are deleted but not
/// restorable.
#[tokio::test]
async fn a_via_apply_copper_cannot_recreate_is_not_restorable() {
    let mut state = fixture();
    let mut via = gnd_via(LAYERED_VIA, 110);
    let stack = via.pad_stack.as_mut().unwrap();
    stack.r#type = PadStackType::PstFrontInnerBack as i32;
    let mut inner = stack.copper_layers[0].clone();
    inner.layer = BoardLayer::BlIn1Cu as i32;
    inner.size = Some(Vector2 {
        x_nm: 400_000,
        y_nm: 400_000,
    });
    stack.copper_layers.push(inner);
    insert(&mut state, Item::Via(Box::new(via)));
    let mut untyped = gnd_via(UNTYPED_VIA, 120);
    untyped.r#type = ViaType::VtUnknown as i32;
    insert(&mut state, Item::Via(Box::new(untyped)));
    let scene = Scene::new(state).await;
    let (error, plan) = scene.call(TOOL, json!({"nets": ["GND"]})).await;
    assert!(!error, "{plan}");
    assert_eq!(
        plan["not_restorable"],
        json!([LAYERED_VIA, UNTYPED_VIA]),
        "{plan}"
    );
    assert_eq!(plan["nets"]["GND"]["via_count"], 3, "{plan}");
    assert_eq!(
        plan["restore_plan"]["vias"].as_array().unwrap().len(),
        1,
        "{plan}"
    );
}

/// Copper on no net is deleted but not restorable, since apply_copper
/// refuses an empty net and one refused row would refuse the whole restore.
/// The rest of the plan still applies.
#[tokio::test]
async fn unconnected_copper_is_not_restorable() {
    let mut state = fixture();
    let mut track = state.items[GND_TRACK_1].clone();
    if let Item::Track(track) = &mut track {
        track.id = Some(Kiid {
            value: LOOSE_TRACK.into(),
        });
        track.net = None;
    }
    insert(&mut state, track);
    let mut via = gnd_via(LOOSE_VIA, 110);
    via.net = None;
    insert(&mut state, Item::Via(Box::new(via)));
    let mut arc = state.items[ROW1_ARC].clone();
    if let Item::Arc(arc) = &mut arc {
        arc.id = Some(Kiid {
            value: LOOSE_ARC.into(),
        });
        arc.net = None;
    }
    insert(&mut state, arc);
    let scene = Scene::new(state).await;
    let (error, plan) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1, GND_VIA, LOOSE_TRACK, LOOSE_VIA, LOOSE_ARC]}),
        )
        .await;
    assert!(!error, "{plan}");
    assert_eq!(
        plan["not_restorable"],
        json!([LOOSE_TRACK, LOOSE_VIA, LOOSE_ARC]),
        "{plan}"
    );
    assert_eq!(
        plan["restore_plan"]["tracks"].as_array().unwrap().len(),
        1,
        "{plan}"
    );
    assert_eq!(
        plan["restore_plan"]["vias"].as_array().unwrap().len(),
        1,
        "{plan}"
    );
    assert_eq!(apply_copper_faults(&plan), Vec::<String>::new(), "{plan}");
}

/// A requested item deleted by someone else once the commit is open no
/// longer resolves: the commit is dropped and the request refused
/// (plan_blocked, as before the commit), not reported stale.
#[tokio::test]
async fn an_item_gone_inside_the_commit_is_refused_not_stale() {
    let scene = Scene::new(fixture()).await;
    let (_, plan) = scene
        .call(TOOL, json!({"uuids": [GND_TRACK_1, GND_TRACK_2]}))
        .await;
    scene.state.lock().unwrap().vanish_on_commit = Some(GND_TRACK_2);
    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1, GND_TRACK_2], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains(GND_TRACK_2), "{body}");
    assert!(body.to_string().contains("nothing was deleted"), "{body}");
    let state = scene.state.lock().unwrap();
    assert_eq!((state.commits, state.drops, state.deletes), (1, 1, 0));
}

/// A readback row without an id can't show that a requested item is gone,
/// so a deletion KiCad acknowledged but didn't carry out is not reported
/// complete: the outcome is uncertain.
#[tokio::test]
async fn a_readback_row_without_an_id_is_not_read_as_deleted() {
    let mut state = fixture();
    state.ignore = true;
    state.idless_by_id = true;
    let scene = Scene::new(state).await;
    let (_, error, body) = scene.plan_and_apply(TOOL, json!({"nets": ["GND"]})).await;
    assert!(error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(body.to_string().contains("without an id"), "{body}");
}

/// An arc comes back through its three points. One whose points lie in line,
/// which apply_copper refuses, is deleted but not restorable.
#[tokio::test]
async fn an_arc_is_restorable_unless_its_points_lie_in_line() {
    let mut state = fixture();
    insert(&mut state, straight_arc(LOOSE_ARC));
    let scene = Scene::new(state).await;
    let (error, plan) = scene
        .call(TOOL, json!({"uuids": [ROW1_ARC, LOOSE_ARC]}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(
        plan["restore_plan"]["arcs"],
        json!([{"start": {"x": 40.0, "y": 10.0}, "mid": {"x": 45.0, "y": 12.0},
                "end": {"x": 50.0, "y": 10.0}, "layer": "F.Cu", "net": "ROW1", "width": 0.25}])
    );
    assert_eq!(plan["not_restorable"], json!([LOOSE_ARC]), "{plan}");
    assert_eq!(apply_copper_faults(&plan), Vec::<String>::new(), "{plan}");
}

/// A locked item refuses the request unless include_locked is set. A via KiCad
/// sent without its padstack is deleted but listed as not restorable.
#[tokio::test]
async fn locked_items_need_include_locked() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene.call(TOOL, json!({"nets": ["ROW1"]})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains(ROW1_VIA), "{body}");

    let (plan, error, done) = scene
        .plan_and_apply(TOOL, json!({"nets": ["ROW1"], "include_locked": true}))
        .await;
    assert_eq!(plan["locked_deleted_count"], 1);
    assert!(plan.get("kept_locked").is_none(), "{plan}");
    assert_eq!(plan["nets"]["ROW1"]["arc_count"], 1);
    assert_eq!(plan["not_restorable"], json!([ROW1_VIA]));
    assert_eq!(plan["restore_plan"]["vias"], json!([]));
    // A 10 mm track, then a 10 mm chord with a 2 mm sagitta (radius 7.25 mm).
    assert_eq!(plan["nets"]["ROW1"]["length_mm"], 21.035, "{plan}");
    assert!(!error, "{done}");
    assert!(scene.items().values().all(|item| item.net() == "GND"));
}

/// `unlocked_only` deletes the unlocked part of the selection and lists the
/// rest, an item of unknown lock state included. The per-net figures and the
/// restore plan hold only what is deleted: the kept via has no padstack, so it
/// would be in `not_restorable`.
#[tokio::test]
async fn unlocked_only_keeps_and_lists_the_locked_items() {
    let mut state = fixture();
    state.set_lock(ROW1_ARC, LockedState::LsUnknown);
    let scene = Scene::new(state).await;
    let before = scene.items();
    let args = json!({"all": true, "unlocked_only": true});
    let mut bounded = args.clone();
    bounded["limit"] = json!(1);
    let (error, plan) = scene.call(TOOL, bounded).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["kept_locked_count"], 2, "{plan}");
    assert_eq!(plan["kept_locked_shown"], 1, "{plan}");
    assert_eq!(plan["kept_locked_truncated"], true, "{plan}");
    assert_eq!(plan["kept_locked"], json!([ROW1_ARC]), "{plan}");

    let (plan, error, done) = scene.plan_and_apply(TOOL, args).await;
    assert!(!error, "{done}");
    for body in [&plan, &done] {
        assert_eq!(
            body["deleted_uuids"],
            json!([GND_TRACK_1, GND_TRACK_2, ROW1_TRACK, GND_VIA]),
            "{body}"
        );
        assert_eq!(body["kept_locked"], json!([ROW1_ARC, ROW1_VIA]), "{body}");
        assert_eq!(body["kept_locked_truncated"], false, "{body}");
        assert_eq!(body["locked_deleted_count"], 0, "{body}");
        let row1 = &body["nets"]["ROW1"];
        assert_eq!(row1["track_count"], 1, "{body}");
        assert_eq!(row1["arc_count"], 0, "{body}");
        assert_eq!(row1["via_count"], 0, "{body}");
        let rows = |kind: &str| body["restore_plan"][kind].as_array().map(Vec::len);
        assert_eq!(rows("tracks"), Some(3), "{body}");
        assert_eq!(rows("arcs"), Some(0), "{body}");
        assert_eq!(rows("vias"), Some(1), "{body}");
        assert_eq!(body["not_restorable"], json!([]), "{body}");
    }
    assert_eq!(scene.writes(), (0, 1));
    let mut kept = before;
    kept.retain(|id, _| [ROW1_ARC, ROW1_VIA].contains(&id.as_str()));
    assert_eq!(scene.items(), kept);
}

/// When everything selected is locked, the dry run names it with nothing to
/// delete, and the apply reports `unchanged` without opening a commit.
#[tokio::test]
async fn unlocked_only_with_everything_locked_changes_nothing() {
    let scene = Scene::new(fixture()).await;
    let (plan, error, done) = scene
        .plan_and_apply(
            TOOL,
            json!({"nets": ["ROW1"], "item_types": ["via"], "unlocked_only": true}),
        )
        .await;
    assert_eq!(plan["changed_count"], 0, "{plan}");
    assert_eq!(plan["kept_locked"], json!([ROW1_VIA]), "{plan}");
    assert!(!error, "{done}");
    assert_eq!(done["unchanged"], true, "{done}");
    assert_eq!(done["kept_locked"], json!([ROW1_VIA]), "{done}");
    assert_eq!(scene.state.lock().unwrap().commits, 0);
}

/// `unlocked_only` contradicts `include_locked`, and does not skip a locked
/// item the caller named by UUID.
#[tokio::test]
async fn unlocked_only_refuses_include_locked_and_a_named_locked_item() {
    let scene = Scene::new(fixture()).await;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"nets": ["ROW1"], "unlocked_only": true, "include_locked": true}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "unlocked_only", "{body}");

    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1, ROW1_VIA], "unlocked_only": true}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let reason = body["error"]["reasons"][0].as_str().unwrap();
    assert!(reason.contains("leave them out of uuids"), "{body}");
    assert!(reason.ends_with(&format!(": {ROW1_VIA}")), "{body}");
}

/// The lock state that counts is the one at the deletion: an item locked after
/// the dry run, before the apply or once its commit is open, makes the plan
/// stale. The board text is frozen, so only the items can show the change.
#[tokio::test]
async fn an_item_locked_after_the_plan_is_not_deleted() {
    for inside in [false, true] {
        let mut state = fixture();
        state.freeze_text = true;
        let scene = Scene::new(state).await;
        let mut args = json!({"nets": ["GND"], "unlocked_only": true});
        let (error, plan) = scene.call(TOOL, args.clone()).await;
        assert!(!error, "{plan}");
        {
            let mut state = scene.state.lock().unwrap();
            if inside {
                state.lock_on_commit = Some(GND_TRACK_1);
            } else {
                state.set_lock(GND_TRACK_1, LockedState::LsLocked);
            }
        }
        args["dry_run"] = json!(false);
        args["expected_plan_revision"] = plan["plan_revision"].clone();
        let (error, body) = scene.call(TOOL, args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        assert_eq!(scene.writes(), (0, 0));
        assert_eq!(scene.state.lock().unwrap().commits, usize::from(inside));
    }
}

/// An apply with `include_locked` can't use the revision of an `unlocked_only`
/// dry run, which showed the locked items as kept.
#[tokio::test]
async fn an_unlocked_only_plan_does_not_delete_locked_items() {
    let scene = Scene::new(fixture()).await;
    let (error, plan) = scene
        .call(TOOL, json!({"nets": ["ROW1"], "unlocked_only": true}))
        .await;
    assert!(!error, "{plan}");
    let (error, body) = scene
        .call(
            TOOL,
            json!({"nets": ["ROW1"], "include_locked": true, "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert_eq!(scene.writes(), (0, 0));
}

/// `limit` bounds only the UUID lists: `changed_count` and
/// `not_restorable_count` count every item, the restore plan stays whole,
/// and the plan applies, every item deleted, under another limit.
#[tokio::test]
async fn limit_bounds_only_the_listed_uuids() {
    let mut state = fixture();
    insert(&mut state, straight_arc(ROW1_ARC));
    let scene = Scene::new(state).await;
    let args = json!({"all": true, "include_locked": true});
    let (error, whole) = scene.call(TOOL, args.clone()).await;
    assert!(!error, "{whole}");
    assert_eq!(
        whole["deleted_uuids"],
        json!([
            GND_TRACK_1,
            GND_TRACK_2,
            ROW1_TRACK,
            ROW1_ARC,
            GND_VIA,
            ROW1_VIA
        ])
    );
    assert_eq!(whole["changed_shown"], 6, "{whole}");
    assert_eq!(whole["changed_truncated"], false);
    assert_eq!(whole["not_restorable"], json!([ROW1_ARC, ROW1_VIA]));
    assert_eq!(whole["not_restorable_count"], 2);
    assert_eq!(whole["not_restorable_shown"], 2);
    assert_eq!(whole["not_restorable_truncated"], false);
    assert_eq!(
        whole["restore_plan"]["tracks"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(
        whole["restore_plan"]["vias"].as_array().map(Vec::len),
        Some(1)
    );

    let mut bounded = args.clone();
    bounded["limit"] = json!(1);
    let (error, plan) = scene.call(TOOL, bounded).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 6, "{plan}");
    assert_eq!(plan["deleted_uuids"], json!([GND_TRACK_1]));
    assert_eq!(plan["changed_shown"], 1);
    assert_eq!(plan["changed_truncated"], true);
    assert_eq!(plan["not_restorable"], json!([ROW1_ARC]));
    assert_eq!(plan["not_restorable_count"], 2);
    assert_eq!(plan["not_restorable_shown"], 1);
    assert_eq!(plan["not_restorable_truncated"], true);
    assert_eq!(plan["restore_plan"], whole["restore_plan"]);
    assert_eq!(plan["nets"], whole["nets"]);

    let mut apply = args;
    apply["limit"] = json!(0);
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, done) = scene.call(TOOL, apply).await;
    assert!(!error, "{done}");
    assert_eq!(done["changed_count"], 6, "{done}");
    assert_eq!(done["deleted_uuids"], json!([]));
    assert_eq!(done["changed_truncated"], true);
    assert_eq!(done["not_restorable"], json!([]));
    assert_eq!(done["not_restorable_count"], 2);
    assert_eq!(done["not_restorable_truncated"], true);
    assert_eq!(done["restore_plan"], whole["restore_plan"]);
    assert_eq!(scene.writes(), (0, 1));
    assert!(scene.items().is_empty(), "{:?}", scene.items());
}

/// With `output`, the plan goes to that file before the deletion and the
/// response names it; an apply finds its own dry run's file. Once the copper
/// is gone the file is its only record, so a later plan does not replace it.
#[tokio::test]
async fn the_restore_plan_goes_to_the_output_file() {
    let scene = Scene::new(fixture()).await;
    let mut args = json!({"all": true, "include_locked": true});
    let (error, inline) = scene.call(TOOL, args.clone()).await;
    assert!(!error, "{inline}");

    let output = scene.path.with_file_name("restore.json");
    args["output"] = json!(output);
    let (plan, error, done) = scene.plan_and_apply(TOOL, args.clone()).await;
    assert!(!error, "{done}");
    assert_eq!(scene.writes(), (0, 1));
    assert_eq!(plan["plan_revision"], inline["plan_revision"]);
    for body in [&plan, &done] {
        assert!(body.get("restore_plan").is_none(), "{body}");
        assert_eq!(body["restore_plan_output"], json!(output), "{body}");
        assert_eq!(body["restore_plan_tracks"], 3, "{body}");
        assert_eq!(body["restore_plan_arcs"], 1, "{body}");
        assert_eq!(body["restore_plan_vias"], 1, "{body}");
    }
    let written = std::fs::read_to_string(&output).unwrap();
    let held: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(held, inline["restore_plan"]);

    let (error, refused) = scene.call(TOOL, args).await;
    assert!(error, "{refused}");
    assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused}");
    assert_eq!(refused["error"]["field"], "output", "{refused}");
    assert_eq!(std::fs::read_to_string(&output).unwrap(), written);
}

/// An apply whose file is refused or cannot be written deletes nothing.
#[tokio::test]
async fn nothing_is_deleted_without_the_restore_plan_file() {
    let scene = Scene::new(fixture()).await;
    let before = scene.items();
    let mut args = json!({"nets": ["GND"]});
    let (error, plan) = scene.call(TOOL, args.clone()).await;
    assert!(!error, "{plan}");
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    // A link to itself cannot be resolved.
    #[cfg(unix)]
    std::os::unix::fs::symlink("loop", scene.path.with_file_name("loop")).unwrap();
    for (name, kind, reason) in [
        (
            "board.kicad_sch".to_string(),
            "invalid_argument",
            "destination overlaps the board",
        ),
        // Passes the check, but no file can be made there.
        #[cfg(target_os = "linux")]
        (
            "/proc/restore.json".to_string(),
            "handler_error",
            "the restore plan was not written",
        ),
        #[cfg(unix)]
        (
            "loop/restore.json".to_string(),
            "handler_error",
            "could not resolve report destination",
        ),
    ] {
        args["output"] = json!(scene.path.with_file_name(name));
        let (error, body) = scene.call(TOOL, args.clone()).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        let told = body["error"]["reason"].as_str().unwrap();
        assert!(told.contains(reason), "{body}");
    }
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.items(), before);
}

/// The dry run's file stands in for the apply's write only when that failed
/// because the file is there, not in a folder that takes no write.
#[cfg(unix)]
#[tokio::test]
async fn the_same_plan_does_not_excuse_another_write_failure() {
    use std::os::unix::fs::PermissionsExt;

    let scene = Scene::new(fixture()).await;
    let before = scene.items();
    let folder = scene.path.with_file_name("read-only");
    let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
    let mut args = json!({"nets": ["GND"], "output": folder.join("restore.json")});
    let (error, plan) = scene.call(TOOL, args.clone()).await;
    assert!(!error, "{plan}");

    mode(0o555).unwrap();
    if std::fs::write(folder.join("probe"), "").is_ok() {
        eprintln!("witness unavailable: mode bits did not prevent writing");
        return;
    }
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, body) = scene.call(TOOL, args).await;
    mode(0o755).unwrap();
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let told = body["error"]["reason"].as_str().unwrap();
    assert!(told.contains("the restore plan was not written"), "{body}");
    assert_eq!(scene.writes(), (0, 0));
    assert_eq!(scene.items(), before);
}

/// With no `limit`, 50 UUIDs are listed in each list, and the counts count
/// every item.
#[tokio::test]
async fn fifty_uuids_are_listed_when_no_limit_is_named() {
    let mut state = fixture();
    for n in 1..=50 {
        insert(
            &mut state,
            straight_arc(&format!("c0000000-0000-4000-8000-{n:012}")),
        );
    }
    let scene = Scene::new(state).await;
    let (error, plan) = scene
        .call(TOOL, json!({"nets": ["ROW1"], "include_locked": true}))
        .await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 53, "{plan}");
    assert_eq!(plan["changed_shown"], 50);
    assert_eq!(plan["changed_truncated"], true);
    assert_eq!(plan["deleted_uuids"].as_array().map(Vec::len), Some(50));
    assert_eq!(plan["not_restorable_count"], 51);
    assert_eq!(plan["not_restorable_shown"], 50);
    assert_eq!(plan["not_restorable_truncated"], true);
    assert_eq!(plan["not_restorable"].as_array().map(Vec::len), Some(50));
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
    let output = scene.path.with_file_name("restore.json");
    scene.state.lock().unwrap().generation += 1;
    let (error, body) = scene
        .call(
            TOOL,
            json!({"uuids": [GND_TRACK_1], "dry_run": false,
                "expected_plan_revision": plan["plan_revision"], "output": output}),
        )
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body}");
    assert!(!output.exists());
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
/// puts it back from the restore plan and locks it again. Then it unlocks the
/// tracks and deletes the net's unlocked items, which keeps the via:
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_ROUTING_BOARD=... cargo test -p copperpour-tools-pcb
/// --locked live_routing_delete_and_restore -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a running KiCad GUI with its IPC API enabled and a disposable board"]
async fn live_routing_delete_and_restore() {
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_ROUTING_BOARD")
            .expect("name a disposable open board, never a user's design"),
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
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

    let tracks = |locked: bool| json!({"locked": locked, "nets": ["GND"], "item_types": ["track"]});
    let unlocked_only = json!({"nets": ["GND"], "unlocked_only": true});
    apply("set_routing_lock", tracks(false)).await;
    let (error, plan) = call(TOOL, unlocked_only.clone()).await;
    assert!(!error, "{plan}");
    assert_eq!(plan["changed_count"], 2, "{plan}");
    // Locked again after the plan: stale, and nothing is deleted.
    apply("set_routing_lock", tracks(true)).await;
    let mut late = unlocked_only.clone();
    late["dry_run"] = json!(false);
    late["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, stale) = call(TOOL, late).await;
    assert!(error, "{stale}");
    assert_eq!(stale["error"]["kind"], "stale_target", "{stale}");

    apply("set_routing_lock", tracks(false)).await;
    let (_, deleted) = apply(TOOL, unlocked_only).await;
    assert_eq!(deleted["nets"]["GND"]["track_count"], 2, "{deleted}");
    assert_eq!(deleted["kept_locked_count"], 1, "{deleted}");
    let (_, left) = call(TOOL, json!({"nets": ["GND"], "include_locked": true})).await;
    assert_eq!(left["deleted_uuids"], deleted["kept_locked"], "{left}");
    assert_eq!(left["locked_deleted_count"], 1, "{left}");
}

#[tokio::test]
async fn vias_a_stitching_area_generated_are_not_deleted() {
    Scene::keeps_generated_vias(TOOL, json!({})).await;
}

/// `unlocked_only` sorts what is left once the generated vias are out: an
/// unlocked one is not deleted, and a locked one is not listed as kept.
#[tokio::test]
async fn unlocked_only_leaves_generated_vias_out() {
    for selection in [json!({"all": true}), json!({"nets": ["GND", "ROW1"]})] {
        let mut state = fixture();
        state.generated = vec![GND_VIA, ROW1_VIA];
        let scene = Scene::new(state).await;
        let mut args = selection;
        args["unlocked_only"] = json!(true);
        let (_, error, done) = scene.plan_and_apply(TOOL, args).await;
        assert!(!error, "{done}");
        assert_eq!(done["generated_vias_left_out"], 2, "{done}");
        assert_eq!(done["kept_locked_count"], 0, "{done}");
        assert_eq!(done["changed_count"], 4, "{done}");
        let items = scene.items();
        let left: Vec<_> = items.keys().map(String::as_str).collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(
            left.contains(&GND_VIA) && left.contains(&ROW1_VIA),
            "{left:?}"
        );
    }
}
