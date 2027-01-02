//! A track or via that KiCad joins to copper of another net must not leave
//! any copper on another net (#2154). On commit KiCad gives connected copper
//! one net; the double does so by hand, at each commit that publishes.
use super::traces::route_pad_to_pad_tests::{footprint_on, hand_built_copper_reads, moved_r1};
use crate::tools::pcb_board::board_mock::{ItemStore, item_kiid, spawn_kicad_holding_items};
use copperpour_ipc::builders::{any_is, build_track, build_via, net, pack_any};
use copperpour_ipc::proto::kiapi;
use kiapi::board::types::{BoardLayer, Track, Via};
use kiapi::common::types::Kiid;
use prost::Message;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// A GND via, a GND track, one on B.Cu, a track with no net, and the VCC via `move_via`
/// moves. [`board_items`] also has N1, whose pads have no net, the second where
/// `plan_bga_fanout` puts the via of pad B2 of U2.
const OTHER_VIA: &str = "other-via";
const OTHER_TRACK: &str = "other-track";
const BACK_TRACK: &str = "back-track";
const NO_NET_TRACK: &str = "no-net-track";
const MOVED_VIA: &str = "moved-via";

fn via(id: &str, net: &str, code: i32, x: f64) -> prost_types::Any {
    let mut via = build_via(net, code, x, 80.0, 0.3, 0.6);
    via.id = Some(Kiid { value: id.into() });
    pack_any(&via, "kiapi.board.types.Via")
}

/// A track along y = 80 from `x`, 5 mm long.
fn track(id: &str, net: &str, code: i32, x: f64) -> prost_types::Any {
    let layer = if id == BACK_TRACK { "B.Cu" } else { "F.Cu" };
    let mut track = build_track(net, code, layer, 0.2, x, 80.0, x + 5.0, 80.0);
    track.id = Some(Kiid { value: id.into() });
    pack_any(&track, "kiapi.board.types.Track")
}

fn board_items() -> Vec<prost_types::Any> {
    let mut items = moved_r1();
    items.extend([
        via(OTHER_VIA, "GND", 2, 70.0),
        track(OTHER_TRACK, "GND", 2, 80.0),
        track(BACK_TRACK, "GND", 2, 90.0),
        track(NO_NET_TRACK, "", 0, 50.0),
        via(MOVED_VIA, "VCC", 1, 60.0),
        footprint_on(
            None,
            "N1",
            (30.0, 80.0),
            &[("1", 30.0, 80.0), ("2", 44.289, 18.089)],
        ),
    ]);
    items
}

/// Store each of `ids` on VCC.
fn move_to_vcc(store: &mut ItemStore, ids: &[&str]) {
    for item in &mut store.items {
        if !item_kiid(item).is_some_and(|id| ids.contains(&id.as_str())) {
            continue;
        }
        if any_is(item, "kiapi.board.types.Via") {
            let mut via = Via::decode(item.value.as_slice()).unwrap();
            via.net = Some(net("VCC", 1));
            *item = pack_any(&via, "kiapi.board.types.Via");
        } else {
            let mut track = Track::decode(item.value.as_slice()).unwrap();
            track.net = Some(net("VCC", 1));
            *item = pack_any(&track, "kiapi.board.types.Track");
        }
    }
}

/// A saved board with U2, a BGA whose only pad on a net, VCC, is B2.
fn board_text() -> String {
    let text = include_str!(
        "../../../../../copperpour-sexp/tests/fixtures/placement/placement_fixture.kicad_pcb"
    );
    let b2 = text.find("(pad \"B2\"").unwrap();
    let size = b2 + text[b2..].find("(size").unwrap();
    format!("{}(net \"VCC\") {}", &text[..size], &text[size..])
}

/// `tool` on a board of [`board_items`] where KiCad moves `moved` to VCC at
/// each of the first `moving` commits. Returns whether it failed,
/// its answer, the items held after it and how many `CreateItems` were sent.
async fn call(
    tool: &str,
    arguments: Value,
    moved: &'static [&'static str],
    moving: usize,
) -> (bool, Value, Vec<prost_types::Any>, usize) {
    call_answering(tool, arguments, moved, moving, |_| None).await
}

/// As [`call`], with `answer`, when it gives one, for KiCad's to a command.
/// Checks that no answer is kept as an error report but one: `move_via` keeps
/// every outcome it cannot confirm.
async fn call_answering(
    tool: &str,
    arguments: Value,
    moved: &'static [&'static str],
    moving: usize,
    answer: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
) -> (bool, Value, Vec<prost_types::Any>, usize) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("target.kicad_pcb");
    std::fs::write(&board, board_text()).unwrap();
    let store = Arc::new(Mutex::new(ItemStore {
        items: board_items(),
        ..Default::default()
    }));
    let commits = Mutex::new(0);
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "VCC", "GND"],
        store.clone(),
        |_| {},
        move |command, store| {
            if command.type_url.ends_with("EndCommit") {
                let mut commits = commits.lock().unwrap();
                *commits += 1;
                if *commits <= moving {
                    move_to_vcc(store, moved);
                }
            }
            if let Some(answer) = answer(command) {
                return Some(answer);
            }
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                return Some(pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        copper_layer_count: 2,
                        layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ));
            }
            hand_built_copper_reads(command, &store.items)
        },
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let mut arguments = arguments;
    arguments["board"] = json!(board);
    let result = crate::test_support::served_call(&handler, tool, arguments).await;
    let body = copperpour_tool_api::test_support::result_json(&result);
    let kept = tool == "move_via" && body["error"]["kind"] == "ipc_outcome_unknown";
    let captured = reporter.captured();
    assert_eq!(captured.len(), usize::from(kept), "{tool}: {captured:?}");
    let store = store.lock().unwrap();
    (result.is_error, body, store.items.clone(), store.creates)
}

/// What KiCad moves when copper of another net is among it.
const ALL: [&str; 3] = [OTHER_VIA, OTHER_TRACK, NO_NET_TRACK];

/// Each tool's call, none of which touches other copper on the board.
fn calls() -> [(&'static str, Value); 5] {
    let ends = json!({ "layer": "F.Cu", "x1": 10.0, "y1": 10.0, "x2": 20.0, "y2": 10.0 });
    let with = |more: Value| {
        let mut arguments = ends.clone();
        let fields = arguments.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        arguments
    };
    [
        ("route_trace", with(json!({ "net_name": "VCC" }))),
        (
            "route_differential_pair",
            with(json!({ "net_pos": "VCC", "net_neg": "GND" })),
        ),
        (
            "route_pad_to_pad",
            json!({ "net_name": "VCC", "ref1": "R1", "pad1": "1", "ref2": "R2", "pad2": "2" }),
        ),
        (
            "add_via",
            json!({ "net_name": "VCC", "x": 15.0, "y": 15.0 }),
        ),
        (
            "move_via",
            json!({ "uuid": MOVED_VIA, "x": 15.0, "y": 15.0 }),
        ),
    ]
}

#[tokio::test]
async fn copper_kicad_moves_to_another_net_is_put_back_and_the_call_refused() {
    for (tool, arguments) in calls() {
        let (is_error, body, held, _) = call(tool, arguments, &ALL, 1).await;

        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
        assert_eq!(body["error"]["operation"], tool, "{body}");
        assert_eq!(
            body["error"]["reasons"],
            json!([
                "track 'no-net-track': KiCad moved it from no net to 'VCC'",
                "track 'other-track': KiCad moved it from 'GND' to 'VCC'",
                "via 'other-via': KiCad moved it from 'GND' to 'VCC'",
            ]),
            "{tool}"
        );
        assert_eq!(held, board_items(), "{tool}: the board is as it was");
    }
}

/// A via asked for with no net that KiCad stores on one is not what was asked
/// for, so it is removed again.
#[tokio::test]
async fn a_new_via_with_no_net_stored_on_one_is_removed_and_refused() {
    let no_net = json!({ "net_name": "", "x": 15.0, "y": 15.0 });
    let (is_error, body, held, _) = call("add_via", no_net, &["created-1"], 1).await;

    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!(["the new via at (15, 15): KiCad stored it on 'VCC', not no net"]),
        "{body}"
    );
    assert_eq!(held, board_items());
}

#[tokio::test]
async fn copper_that_does_not_go_back_is_an_unknown_outcome() {
    for (tool, arguments) in calls() {
        let (is_error, body, ..) = call(tool, arguments, &ALL, 2).await;

        assert!(is_error, "{tool}: {body}");
        let error = &body["error"];
        assert_eq!(error["kind"], "ipc_outcome_unknown", "{tool}: {body}");
        let reason = error["reason"].as_str().unwrap();
        assert!(
            reason.contains("via 'other-via': KiCad moved it from 'GND' to 'VCC'")
                && reason.contains(
                    "do not read back on their nets: no-net-track, other-track, other-via"
                ),
            "{tool}: {reason}"
        );
    }
}

/// KiCad can say it created an item without returning it. Its net cannot be
/// checked then, so the call is no success.
#[tokio::test]
async fn an_item_kicad_does_not_return_is_an_unknown_outcome() {
    use kiapi::common::commands::{
        CreateItemsResponse, ItemCreationResult, ItemStatus, ItemStatusCode,
    };
    let (tool, arguments) = calls()[0].clone();
    let (is_error, body, ..) = call_answering(tool, arguments, &[], 0, |command| {
        command.type_url.ends_with("CreateItems").then(|| {
            pack_any(
                &CreateItemsResponse {
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items: vec![ItemCreationResult {
                        status: Some(ItemStatus {
                            code: ItemStatusCode::IscOk as i32,
                            ..Default::default()
                        }),
                        item: None,
                    }],
                    ..Default::default()
                },
                "kiapi.common.commands.CreateItemsResponse",
            )
        })
    })
    .await;

    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("KiCad did not return each item it created"),
        "{reason}"
    );
}

#[test]
fn a_refusal_lists_twenty_conflicts_and_counts_the_rest() {
    let reasons: Vec<String> = (1..=21).map(|n| format!("r{n}")).collect();
    let listed = super::listed_reasons(&reasons);
    assert!(listed.ends_with("; r20; and 1 more"), "{listed}");
    let listed = super::listed_reasons(&reasons[..20]);
    assert!(listed.ends_with("; r20"), "{listed}");
}

/// Copper with no net that takes the new item's loses nothing, so the call
/// stands.
#[tokio::test]
async fn copper_with_no_net_may_take_one() {
    for (tool, arguments) in calls() {
        let (is_error, body, held, _) = call(tool, arguments, &[NO_NET_TRACK], 1).await;

        assert!(!is_error, "{tool}: {body}");
        assert_ne!(held, board_items(), "{tool}");
    }
    let no_net = json!({ "net_name": "", "x": 15.0, "y": 15.0 });
    let (is_error, body, ..) = call("add_via", no_net, &[], 0).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["net"], "", "{body}");
}

/// A track that would touch copper of another net is refused before KiCad is
/// sent anything; one that ends on a track with no net is not.
#[tokio::test]
async fn a_track_onto_copper_of_another_net_is_refused_before_writing() {
    let onto = |x: f64| json!({ "layer": "F.Cu", "x1": x, "y1": 70.0, "x2": x, "y2": 80.0 });
    for (tool, nets) in [
        ("route_trace", json!({ "net_name": "VCC" })),
        (
            "route_differential_pair",
            json!({ "net_pos": "VCC", "net_neg": "GND" }),
        ),
    ] {
        let with_nets = |mut arguments: Value| {
            let fields = arguments.as_object_mut().unwrap();
            fields.extend(nets.as_object().unwrap().clone());
            arguments
        };
        let (is_error, body, held, creates) = call(tool, with_nets(onto(82.0)), &[], 0).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
        assert_eq!(
            body["error"]["reasons"],
            json!(["track (track on VCC) touches track other-track (GND) on F.Cu"]),
            "{tool}"
        );
        assert_eq!(body["copper_check"]["conflict_count"], 1, "{tool}: {body}");
        let message = body["message"].as_str().unwrap();
        assert!(!message.contains("set_pad_net"), "{tool}: {message}");
        assert_eq!((held, creates), (board_items(), 0), "{tool}");

        let (is_error, body, ..) = call(tool, with_nets(onto(52.0)), &[], 0).await;
        assert!(!is_error, "{tool}: {body}");
    }
}

/// KiCad never gives a pad with no net the track's, so the short stays: the
/// track is refused before KiCad is sent anything, naming the pad and the ways
/// to connect it (#2197). A track with no net shorts no such pad, and a refusal
/// names it as such.
#[tokio::test]
async fn a_track_onto_a_pad_with_no_net_is_refused_before_writing() {
    let onto = |x: f64, nets: Value| {
        let mut arguments = json!({ "layer": "F.Cu", "x1": x, "y1": 70.0, "x2": x, "y2": 80.0 });
        let fields = arguments.as_object_mut().unwrap();
        fields.extend(nets.as_object().unwrap().clone());
        arguments
    };
    let pair = json!({ "net_pos": "VCC", "net_neg": "GND" });
    for (tool, nets, named) in [
        ("route_trace", json!({ "net_name": "VCC" }), &["VCC"][..]),
        ("route_differential_pair", pair, &["VCC", "GND"]),
    ] {
        let (is_error, body, held, creates) = call(tool, onto(30.0, nets), &[], 0).await;

        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
        let reasons: Vec<String> = named
            .iter()
            .map(|net| format!("track (track on {net}) touches N1 pad 1 (no net) on F.Cu"))
            .collect();
        assert_eq!(body["error"]["reasons"], json!(reasons), "{tool}");
        let message = body["message"].as_str().unwrap();
        for way_on in [
            "set_pad_net",
            "apply_copper and allow_copper_conflicts: true",
        ] {
            assert!(message.contains(way_on), "{tool}: {message}");
        }
        assert_eq!((held, creates), (board_items(), 0), "{tool}");
    }

    let no_net = json!({ "net_name": "" });
    let (is_error, body, ..) = call("route_trace", onto(30.0, no_net.clone()), &[], 0).await;
    assert!(!is_error, "{body}");
    let (_, body, ..) = call("route_trace", onto(82.0, no_net), &[], 0).await;
    assert_eq!(
        body["error"]["reasons"],
        json!(["track (track on no net) touches track other-track (GND) on F.Cu"])
    );
}

/// As for a track, for the via and fan-out tools (#2210): what would short is
/// refused before KiCad is sent anything, and what may join is written.
#[tokio::test]
async fn a_via_that_would_short_is_refused_before_writing() {
    let add = |net: &str, x: f64| {
        let arguments = json!({ "net_name": net, "x": x, "y": 80.0 });
        ("add_via", arguments)
    };
    let shift = |x: f64| ("move_via", json!({ "uuid": MOVED_VIA, "x": x, "y": 80.0 }));
    let fanout = (
        "plan_bga_fanout",
        json!({ "reference": "U2", "apply": true }),
    );
    let onto_pad = "via (via on VCC) touches N1 pad 1 (no net) on F.Cu";
    let onto_track = "via (via on VCC) touches track other-track (GND) on F.Cu";
    let onto_back = "via (via on VCC) touches track back-track (GND) on B.Cu";
    for ((tool, arguments), reasons) in [
        (add("VCC", 30.0), json!([onto_pad])),
        (add("VCC", 82.0), json!([onto_track])),
        (add("VCC", 92.0), json!([onto_back])),
        (shift(30.0), json!([onto_pad])),
        (shift(82.0), json!([onto_track])),
        (
            fanout,
            json!([
                "stub of pad B2 (track on VCC) touches N1 pad 2 (no net) on F.Cu",
                "via of pad B2 (via on VCC) touches N1 pad 2 (no net) on F.Cu",
            ]),
        ),
    ] {
        let (is_error, body, held, creates) = call(tool, arguments, &[], 0).await;

        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
        assert_eq!(body["error"]["reasons"], reasons, "{tool}");
        let message = body["message"].as_str().unwrap();
        let no_net = reasons[0].as_str().unwrap().contains("(no net)");
        assert_eq!(message.contains("set_pad_net"), no_net, "{tool}: {message}");
        assert_eq!((held, creates), (board_items(), 0), "{tool}");
    }

    for (tool, arguments) in [add("VCC", 52.0), add("", 30.0), shift(52.0)] {
        let (is_error, body, ..) = call(tool, arguments, &[], 0).await;
        assert!(!is_error, "{tool}: {body}");
    }
}
