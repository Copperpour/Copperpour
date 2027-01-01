//! `copy_routing_pattern` on the open board, served by the same double of KiCad.

use super::*;
use kiapi::common::types::{LockedState, Vector2};

const TOOL: &str = "copy_routing_pattern";

/// KiCad with [`LONE_TRACK`] locked, with a mask opening, and moved to
/// (115, 100)-(120, 100), where it ends in [`LONE_VIA`], which is free. Their copies by (15, -10) are the
/// recorded T1 and V1.
async fn kicad_with_a_pattern() -> Kicad {
    with_a_pattern(kicad().await)
}

fn with_a_pattern(kicad: Kicad) -> Kicad {
    let mm = |x_nm: i64| {
        Some(Vector2 {
            x_nm: x_nm * 1_000_000,
            y_nm: 100_000_000,
        })
    };
    kicad.edit_own(LONE_TRACK, |item| {
        let Item::Track(mut track) = item else {
            unreachable!()
        };
        (track.start, track.end) = (mm(115), mm(120));
        track.locked = LockedState::LsLocked as i32;
        Item::Track(track)
    });
    let text = BOARD_TEXT
        .replace("(start 125 100)", "(start 115 100)")
        .replace(
            "(end 128 100)\n\t\t(width 0.25)\n\t\t(layer \"F.Cu\")",
            "(end 120 100) (width 0.25) (layers \"F.Cu\" \"F.Mask\")",
        )
        .replace(
            &format!("(uuid \"{LONE_VIA}\")"),
            &format!("(free yes) (uuid \"{LONE_VIA}\")"),
        );
    kicad.board.lock().unwrap().text = Some(text);
    kicad
}

fn pattern(net_map: Value) -> Value {
    json!({
        "src_x1": 114, "src_y1": 99, "src_x2": 121, "src_y2": 101,
        "dest_x": 129, "dest_y": 89, "net_map": net_map
    })
}

/// The copies are KiCad's own items, shifted and on the mapped net, in one
/// commit; the file is not written. What this KiCad's API does not carry is
/// named, and nothing is on a newer one.
#[tokio::test]
async fn copies_go_into_the_open_board_in_one_commit() {
    let kicad = kicad_with_a_pattern().await;
    let file = std::fs::read(&kicad.board_path).unwrap();
    let arguments = pattern(json!({ "NET_C": "NET_D" }));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments.clone()).await;
    assert!(!is_error, "{answer:#}");
    assert_eq!(answer["uuids"], json!([T1, V1]), "{answer:#}");
    assert_eq!(
        answer["copied_by_kind"],
        json!({ "segment": 1, "arc": 0, "via": 1 })
    );
    assert_eq!(
        (&answer["note"], &answer["excluded_generated"]),
        (&Value::Null, &Value::Null)
    );
    let not_carried = answer["not_carried"][0].as_str().unwrap();
    assert!(not_carried.contains(LONE_VIA) && not_carried.contains(LONE_TRACK));

    assert_eq!(kicad.on_board(), BTreeSet::from([T1, V1].map(String::from)));
    assert_eq!(
        kicad.changes(),
        ["BeginCommit", "CreateItems", "EndCommit:commit"]
    );
    let sent = kicad.board.lock().unwrap().created[0].items.clone();
    let [Item::Track(track), Item::Via(via)] = [&sent[0], &sent[1]].map(routed) else {
        panic!("a track and a via: {sent:?}");
    };
    assert_eq!(track.locked, LockedState::LsLocked as i32);
    assert_eq!((&track.id, &via.id), (&None, &None));
    assert_eq!(track.net.unwrap().name, "NET_D");
    let place = Vector2 {
        x_nm: 135_000_000,
        y_nm: 90_000_000,
    };
    assert_eq!((track.end, via.position), (Some(place), Some(place)));
    assert_eq!(std::fs::read(&kicad.board_path).unwrap(), file);

    kicad.board.lock().unwrap().kicad_11 = true;
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(
        !is_error && answer.get("not_carried").is_none(),
        "{answer:#}"
    );
}

/// #2077: a copy has the source's counterbore and countersink with their
/// dimensions, which Copperpour cannot read from KiCad 11.
#[tokio::test]
async fn a_copied_post_machined_via_keeps_its_dimensions() {
    use crate::tools::pcb_board::board_mock::{post_machined, post_machining};
    let kicad = kicad_with_a_pattern().await;
    kicad.edit_own_message(LONE_VIA, post_machined);
    let machined = post_machining(&kicad.own(LONE_VIA).unwrap());
    let arguments = pattern(json!({ "NET_C": "NET_D" }));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(!is_error, "{answer:#}");
    let sent = kicad.board.lock().unwrap().created[0].items.clone();
    assert_eq!(post_machining(&sent[1]), machined);
}

/// A field whose meaning is not known may not hold for the copy.
#[tokio::test]
async fn a_source_with_a_field_copperpour_does_not_know_is_refused() {
    use crate::tools::pcb_board::board_mock::with_unknown_field;
    for source in [LONE_TRACK, LONE_VIA] {
        let kicad = kicad_with_a_pattern().await;
        kicad.edit_own_message(source, with_unknown_field);
        let arguments = pattern(json!({ "NET_C": "NET_D" }));
        let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
        assert!(is_error, "{answer:#}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer:#}");
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains(source) && message.contains("a copy would not have it"),
            "{message}"
        );
        assert!(kicad.changes().is_empty(), "{:?}", kicad.changes());
    }
}

#[tokio::test]
async fn not_carried_names_a_via_only_for_a_setting_it_has() {
    let kicad = kicad_with_a_pattern().await;
    let text = kicad.board.lock().unwrap().text.clone().unwrap();
    for (setting, named) in [("(teardrops (enabled yes))", true), ("", false)] {
        kicad.board.lock().unwrap().text = Some(text.replace("(free yes)", setting));
        let arguments = pattern(json!({ "NET_C": "NET_D" }));
        let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
        assert!(!is_error, "{answer:#}");
        let not_carried = answer["not_carried"][0].as_str().unwrap();
        assert_eq!(not_carried.contains(LONE_VIA), named, "{not_carried}");
    }
}

#[tokio::test]
async fn a_region_with_nothing_to_copy_writes_nothing_and_says_so() {
    let kicad = kicad_with_a_pattern().await;
    let mut arguments = pattern(json!({}));
    (arguments["src_x1"], arguments["src_x2"]) = (json!(1), json!(2));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(!is_error, "{answer:#}");
    assert_eq!(answer["copied"], 0);
    let note = answer["note"].as_str().unwrap();
    assert!(note.contains("the board was not modified"), "{note}");
    assert!(kicad.changes().is_empty(), "{:?}", kicad.changes());
}

#[tokio::test]
async fn a_copy_that_touches_another_net_is_refused_before_anything_is_sent() {
    let kicad = kicad_with_a_pattern().await;
    // The via's copy lands on R1 pad 1, on NET_A.
    let mut arguments = pattern(json!({}));
    arguments["dest_x"] = json!(103.175);
    arguments["dest_y"] = json!(94);
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "plan_blocked", "{answer:#}");
    let message = answer["message"].as_str().unwrap();
    assert!(
        message.starts_with("copy_routing_pattern refused"),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "copy of {LONE_VIA} (via on NET_C) touches R1 pad 1 (NET_A)"
        )) && message.contains("net_map"),
        "{message}"
    );
    assert!(kicad.changes().is_empty(), "{:?}", kicad.changes());
}

/// KiCad's DRC reports a short where a copy touches a pad with no net.
#[tokio::test]
async fn a_copy_that_touches_copper_with_no_net_is_refused() {
    let kicad = kicad_with_a_pattern().await;
    kicad.edit_own(R2_TRACK, |item| {
        let Item::Track(mut track) = item else {
            unreachable!()
        };
        let y_nm = 90_000_000;
        (track.start, track.end) = (
            Some(Vector2 {
                x_nm: 135_000_000,
                y_nm,
            }),
            Some(Vector2 {
                x_nm: 137_000_000,
                y_nm,
            }),
        );
        track.net = None;
        Item::Track(track)
    });
    let arguments = pattern(json!({ "NET_C": "NET_D" }));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "plan_blocked", "{answer:#}");
    assert!(kicad.changes().is_empty(), "{:?}", kicad.changes());
}

/// The recorded KiCad stores T1 and V1 on NET_D, not on the NET_C asked for.
#[tokio::test]
async fn copies_kicad_stores_on_another_net_are_removed() {
    let kicad = kicad_with_a_pattern().await;
    let (is_error, answer) = kicad.call_tool(TOOL, pattern(json!({}))).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "plan_blocked", "{answer:#}");
    assert_eq!(answer["error"]["operation"], TOOL);
    assert!(kicad.on_board().is_empty());
}

/// A commit whose publish reply is lost is uncertain and reported. Until it is
/// resolved, KiCad's board may be a staged one, so even a copy of nothing is
/// no answer.
#[tokio::test]
async fn an_unconfirmed_commit_is_uncertain_and_blocks_the_next_copy() {
    let quirks = Quirks {
        lose_publish_reply: true,
        ..Default::default()
    };
    let kicad = with_a_pattern(kicad_with(quirks).await);
    let mut arguments = pattern(json!({ "NET_C": "NET_D" }));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments.clone()).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "ipc_outcome_unknown", "{answer:#}");
    assert_eq!(kicad.reports.captured().len(), 1);

    (arguments["src_x1"], arguments["src_x2"]) = (json!(1), json!(2));
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "ipc_outcome_unknown", "{answer:#}");
}

/// The file is edited only when KiCad says that no PCB editor is open, not
/// when it cannot tell which boards are.
#[tokio::test]
async fn the_file_is_edited_only_when_no_editor_can_hold_the_board() {
    let kicad = kicad_with_a_pattern().await;
    std::fs::write(&kicad.board_path, BOARD_TEXT).unwrap();
    let mut arguments = pattern(json!({}));
    arguments["src_x2"] = json!(129);
    for (status, written) in [
        (ApiStatusCode::AsNotReady, false),
        (ApiStatusCode::AsUnimplemented, false),
        (ApiStatusCode::AsUnhandled, true),
    ] {
        kicad.board.lock().unwrap().no_documents = Some(status);
        let (is_error, answer) = kicad.call_tool(TOOL, arguments.clone()).await;
        assert_eq!(is_error, !written, "{status:?}: {answer:#}");
        let file = std::fs::read_to_string(&kicad.board_path).unwrap();
        assert_eq!(file != BOARD_TEXT, written, "{status:?}");
    }

    // Seen open, then gone with no sign of a clean close: the file may be old.
    std::fs::write(&kicad.board_path, BOARD_TEXT).unwrap();
    kicad.board.lock().unwrap().no_documents = None;
    kicad.call_tool(TOOL, arguments.clone()).await;
    kicad.board.lock().unwrap().no_documents = Some(ApiStatusCode::AsUnhandled);
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "editor_unavailable", "{answer:#}");
    let file = std::fs::read_to_string(&kicad.board_path).unwrap();
    assert!(file == BOARD_TEXT, "the file was written");
}

/// A read KiCad refuses while it holds the board is no reason to edit the
/// file, which its next save would replace.
#[tokio::test]
async fn a_failure_on_the_open_board_does_not_fall_back_to_the_file() {
    let kicad = kicad_with_a_pattern().await;
    std::fs::write(&kicad.board_path, BOARD_TEXT).unwrap();
    kicad.board.lock().unwrap().busy_item_reads = true;
    let mut arguments = pattern(json!({}));
    arguments["src_x2"] = json!(129);
    let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
    assert!(is_error, "{answer:#}");
    let file = std::fs::read_to_string(&kicad.board_path).unwrap();
    assert!(file == BOARD_TEXT, "the file was written");
}

#[tokio::test]
async fn a_shift_beyond_kicads_range_is_refused() {
    let kicad = kicad_with_a_pattern().await;
    for field in ["dest_x", "dest_y"] {
        let mut arguments = pattern(json!({ "NET_C": "NET_D" }));
        arguments[field] = json!(1e30);
        let (is_error, answer) = kicad.call_tool(TOOL, arguments).await;
        assert!(is_error, "{answer:#}");
        assert_eq!(kind(&answer), "invalid_argument", "{answer:#}");
        assert_eq!(answer["error"]["field"], field);
    }
    assert!(kicad.changes().is_empty(), "{:?}", kicad.changes());
}
