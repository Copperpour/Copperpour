//! `route_pad_to_pad` tests its track against the copper of the board open in
//! KiCad before it writes (#1711). The double answers with KiCad 10.0.9's own
//! replies for `route_pad_to_pad_1711.kicad_pcb`
//! (`route_pad_to_pad_1711_ipc.README.md`), cut down to what each read asks.
use super::*;
use crate::tools::pcb_board::board_mock::{
    ctx_talking_to, spawn_kicad_holding_board_with_reply_override,
};
use copperpour_ipc::builders::{nm_to_mm, pack_any};
use copperpour_ipc::proto::kiapi;
use copperpour_tool_api::test_support::result_text;
use kiapi::board::commands as board_commands;
use kiapi::common::commands as common_commands;
use kiapi::common::types::KiCadObjectType as Kot;
use prost::Message;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../../../../copperpour-core/tests/fixtures/route_pad_to_pad_1711_",
            $name,
            ".ipc.bin"
        ))
    };
}

const BOARD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/route_pad_to_pad_1711.kicad_pcb");
const NETS: &[u8] = fixture!("nets");
const ENABLED_LAYERS: &[u8] = fixture!("enabled_layers");
const FOOTPRINTS: &[u8] = fixture!("footprints");
const TRACKS: &[u8] = fixture!("tracks");
const VIAS: &[u8] = fixture!("vias");
const ARCS: &[u8] = fixture!("arcs");
const PRESENCE: &[u8] = fixture!("presence");
const FOOTPRINT_BOXES: &[u8] = fixture!("footprint_boxes");
const F_CU_OUTLINES: &[u8] = fixture!("pad_polygons_F_Cu");
const B_CU_OUTLINES: &[u8] = fixture!("pad_polygons_B_Cu");

/// The GND via at (108, 130), on the horizontal-first L from R4 pad 2.
const VIA_ON_HORIZONTAL_FIRST: &str = "e9fb93b1-045f-45ec-8058-a717a5869b28";

/// A departure from the recorded KiCad.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// `GetPadShapeAsPolygon` is refused, so the copper check cannot complete.
    RefusePadShapes,
    /// `GetBoundingBox`, which only the copper check sends, answers `AS_BUSY`.
    BusyBoxes,
}

/// What the double was sent: every command's name, and each track KiCad was
/// asked to create as its ends in mm.
#[derive(Default)]
struct Sent {
    commands: Vec<String>,
    tracks: Vec<((f64, f64), (f64, f64))>,
}

fn name(command: &prost_types::Any) -> String {
    command.type_url.rsplit('.').next().unwrap().to_string()
}

fn recorded(type_name: &str, bytes: &[u8]) -> prost_types::Any {
    prost_types::Any {
        type_url: format!("type.googleapis.com/{type_name}"),
        value: bytes.to_vec(),
    }
}

fn point_mm(vector: &kiapi::common::types::Vector2) -> (f64, f64) {
    (nm_to_mm(vector.x_nm), nm_to_mm(vector.y_nm))
}

/// KiCad's recorded answer to `command`, cut down to the items and layers it
/// asks for, as KiCad answers; `CreateItems` is recorded and accepted.
fn answer(command: &prost_types::Any, sent: &Mutex<Sent>) -> Option<prost_types::Any> {
    let bytes = command.value.as_slice();
    Some(match name(command).as_str() {
        "GetNets" => recorded("kiapi.board.commands.NetsResponse", NETS),
        "GetBoardEnabledLayers" => recorded(
            "kiapi.board.commands.BoardEnabledLayersResponse",
            ENABLED_LAYERS,
        ),
        "GetItems" => {
            let asked = common_commands::GetItems::decode(bytes).unwrap();
            let items = match asked.types.as_slice() {
                [kind] if *kind == Kot::KotPcbFootprint as i32 => FOOTPRINTS,
                [kind] if *kind == Kot::KotPcbTrace as i32 => TRACKS,
                [kind] if *kind == Kot::KotPcbVia as i32 => VIAS,
                [kind] if *kind == Kot::KotPcbArc as i32 => ARCS,
                _ => return None,
            };
            recorded("kiapi.common.commands.GetItemsResponse", items)
        }
        "GetBoundingBox" => {
            let asked = common_commands::GetBoundingBox::decode(bytes).unwrap();
            let all = common_commands::GetBoundingBoxResponse::decode(FOOTPRINT_BOXES).unwrap();
            let mut boxes = common_commands::GetBoundingBoxResponse::default();
            for id in &asked.items {
                let index = all.items.iter().position(|item| item == id)?;
                boxes.items.push(all.items[index].clone());
                boxes.boxes.push(all.boxes[index]);
            }
            pack_any(&boxes, "kiapi.common.commands.GetBoundingBoxResponse")
        }
        "CheckPadstackPresenceOnLayers" => {
            let asked = board_commands::CheckPadstackPresenceOnLayers::decode(bytes).unwrap();
            let mut presence = board_commands::PadstackPresenceResponse::decode(PRESENCE).unwrap();
            presence.entries.retain(|entry| {
                asked.items.contains(entry.item.as_ref().unwrap())
                    && asked.layers.contains(&entry.layer)
            });
            pack_any(&presence, "kiapi.board.commands.PadstackPresenceResponse")
        }
        "GetPadShapeAsPolygon" => {
            let asked = board_commands::GetPadShapeAsPolygon::decode(bytes).unwrap();
            let outlines = match kiapi::board::types::BoardLayer::try_from(asked.layer) {
                Ok(kiapi::board::types::BoardLayer::BlFCu) => F_CU_OUTLINES,
                Ok(kiapi::board::types::BoardLayer::BlBCu) => B_CU_OUTLINES,
                _ => return None,
            };
            let all = board_commands::PadShapeAsPolygonResponse::decode(outlines).unwrap();
            let mut shapes = board_commands::PadShapeAsPolygonResponse::default();
            for pad in &asked.pads {
                let index = all.pads.iter().position(|id| id == pad)?;
                shapes.pads.push(all.pads[index].clone());
                shapes.polygons.push(all.polygons[index].clone());
            }
            pack_any(&shapes, "kiapi.board.commands.PadShapeAsPolygonResponse")
        }
        "CreateItems" => {
            let request = common_commands::CreateItems::decode(bytes).unwrap();
            let mut sent = sent.lock().unwrap();
            for item in &request.items {
                let track = kiapi::board::types::Track::decode(item.value.as_slice()).unwrap();
                sent.tracks.push((
                    point_mm(track.start.as_ref().unwrap()),
                    point_mm(track.end.as_ref().unwrap()),
                ));
            }
            pack_any(
                &common_commands::CreateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items: request
                        .items
                        .into_iter()
                        .map(|item| common_commands::ItemCreationResult {
                            status: Some(common_commands::ItemStatus {
                                code: common_commands::ItemStatusCode::IscOk as i32,
                                error_message: String::new(),
                            }),
                            item: Some(item),
                        })
                        .collect(),
                },
                "kiapi.common.commands.CreateItemsResponse",
            )
        }
        _ => return None,
    })
}

struct Routed {
    is_error: bool,
    body: Value,
    sent: Arc<Mutex<Sent>>,
}

impl Routed {
    fn tracks(&self) -> Vec<((f64, f64), (f64, f64))> {
        self.sent.lock().unwrap().tracks.clone()
    }

    fn sent(&self, command: &str) -> usize {
        let sent = self.sent.lock().unwrap();
        sent.commands.iter().filter(|name| *name == command).count()
    }

    /// A refusal that wrote nothing: no `CreateItems` was sent.
    fn assert_refused_untouched(&self, kind: &str) {
        assert!(self.is_error, "{}", self.body);
        assert_eq!(self.body["error"]["kind"], kind, "{:#}", self.body);
        assert_eq!(self.sent("CreateItems"), 0, "{:#}", self.body);
        assert!(self.tracks().is_empty());
    }
}

/// `route_pad_to_pad` on the board KiCad holds, from `ref1` pad `pad1` to
/// `ref2` pad `pad2` on `net`, on F.Cu with the default width.
async fn route(net: &str, (ref1, pad1): (&str, &str), (ref2, pad2): (&str, &str)) -> Routed {
    route_with(Fault::None, net, (ref1, pad1), (ref2, pad2), json!({})).await
}

async fn route_with(
    fault: Fault,
    net: &str,
    (ref1, pad1): (&str, &str),
    (ref2, pad2): (&str, &str),
    more: Value,
) -> Routed {
    let (_dir, board) =
        copperpour_tool_api::test_support::temp_file("route_pad_to_pad_1711.kicad_pcb", BOARD);
    let sent = Arc::new(Mutex::new(Sent::default()));
    let (recording, answering) = (sent.clone(), sent.clone());
    let server = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        move |command| {
            let name = name(command);
            recording.lock().unwrap().commands.push(name.clone());
            let refuse = |status: kiapi::common::ApiStatusCode, error: &str| {
                Some(kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: error.to_string(),
                    }),
                    header: None,
                    message: None,
                })
            };
            match (fault, name.as_str()) {
                (Fault::RefusePadShapes, "GetPadShapeAsPolygon") => refuse(
                    kiapi::common::ApiStatusCode::AsBadRequest,
                    "the double refuses pad shapes",
                ),
                (Fault::BusyBoxes, "GetBoundingBox") => {
                    refuse(kiapi::common::ApiStatusCode::AsBusy, "KiCad is busy")
                }
                _ => None,
            }
        },
        move |command| answer(command, &answering),
    );
    let ctx = ctx_talking_to(server.address().to_string());
    let mut args = json!({
        "board": board, "net_name": net,
        "ref1": ref1, "pad1": pad1, "ref2": ref2, "pad2": pad2,
    });
    for (key, value) in more.as_object().unwrap() {
        args[key] = value.clone();
    }
    let result = handle_route_pad_to_pad(&args, &ctx).await.unwrap();
    let body = serde_json::from_str(result_text(&result))
        .unwrap_or_else(|_| json!({ "message": result_text(&result) }));
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        BOARD,
        "the saved board is never written"
    );
    assert!(Path::new(&board).exists());
    Routed {
        is_error: result.is_error,
        body,
        sent,
    }
}

/// The issue's reproduction: R1 pad 2 and D1 pad 2 line up, and the one
/// straight track between them runs across D1 pad 1 (GND).
#[tokio::test]
async fn a_straight_track_across_another_nets_pad_is_refused_without_copper() {
    let routed = route("NET_LED", ("R1", "2"), ("D1", "2")).await;
    routed.assert_refused_untouched("plan_blocked");
    let reason = "straight[0] (track on NET_LED) touches D1 pad 1 (GND) on F.Cu";
    assert_eq!(routed.body["error"]["reasons"], json!([reason]));
    assert_eq!(routed.body["copper_check"]["status"], "conflicts");
    assert_eq!(routed.body["copper_check"]["conflicts"][0]["item_pad"], "1");
    let message = routed.body["message"].as_str().unwrap();
    assert!(
        message.starts_with(
            "route_pad_to_pad refused: the straight track from R1 pad 2 to D1 pad 2 would touch"
        ),
        "{message}"
    );
    assert!(message.contains(reason), "{message}");
    assert!(message.contains("Nothing was written"), "{message}");
    assert!(message.contains("route_trace"), "{message}");
    // A straight track has no other path.
    assert!(!message.contains("too"), "{message}");
}

/// An end pad off the route's net is refused by its net, before the copper
/// check reads the board, on any layer.
#[tokio::test]
async fn an_end_pad_on_another_net_is_refused_on_any_layer() {
    for layer in ["F.Cu", "B.Cu"] {
        let routed = route_with(
            Fault::None,
            "NET_LED",
            ("R1", "2"),
            ("D1", "1"),
            json!({ "layer": layer }),
        )
        .await;
        routed.assert_refused_untouched("plan_blocked");
        assert_eq!(
            routed.body["error"]["reasons"],
            json!(["D1 pad 1 is on GND, not NET_LED"]),
            "{layer}"
        );
        let message = routed.body["message"].as_str().unwrap();
        assert!(
            message.starts_with("route_pad_to_pad refused: D1 pad 1 is on GND, not NET_LED."),
            "{message}"
        );
        assert_eq!(routed.sent("GetBoundingBox"), 0, "{layer}");
    }
}

#[tokio::test]
async fn an_end_pad_with_no_net_is_refused_on_any_layer() {
    for layer in ["F.Cu", "B.Cu"] {
        let routed = route_with(
            Fault::None,
            "NET_D",
            ("R7", "2"),
            ("R6", "2"),
            json!({ "layer": layer }),
        )
        .await;
        routed.assert_refused_untouched("plan_blocked");
        assert_eq!(
            routed.body["error"]["reasons"],
            json!(["R7 pad 2 has no net"]),
            "{layer}"
        );
    }
}

/// A pad with no net is refused even on a route with no net: KiCad lists
/// net 0 by its empty name, so `net_name: ""` passes the preflight.
#[tokio::test]
async fn a_pad_with_no_net_is_refused_on_a_route_with_no_net() {
    let routed = route("", ("R7", "2"), ("R7", "2")).await;
    routed.assert_refused_untouched("plan_blocked");
    assert_eq!(
        routed.body["error"]["reasons"],
        json!(["R7 pad 2 has no net", "R7 pad 2 has no net"])
    );
}

/// Both ends are named when both are off the route's net.
#[tokio::test]
async fn both_end_pads_off_the_net_are_named() {
    let routed = route("NET_B", ("R1", "1"), ("D1", "1")).await;
    routed.assert_refused_untouched("plan_blocked");
    assert_eq!(
        routed.body["error"]["reasons"],
        json!([
            "R1 pad 1 is on NET_IN, not NET_B",
            "D1 pad 1 is on GND, not NET_B"
        ])
    );
}

#[tokio::test]
async fn a_clear_l_is_routed_as_drawn() {
    let routed = route("NET_D", ("R6", "2"), ("R7", "1")).await;
    assert!(!routed.is_error, "{:#}", routed.body);
    assert_eq!(
        routed.tracks(),
        [
            ((106.825, 142.5), (109.175, 142.5)),
            ((109.175, 142.5), (109.175, 147.5))
        ]
    );
    assert_eq!(routed.body["path"], "horizontal_first");
    let check = &routed.body["copper_check"];
    assert_eq!(check["status"], "clear", "{check}");
    assert_eq!(check["conflict_count"], 0);
    // R6 and R7, whose boxes meet the Ls, have four pads; the board's GND
    // track and two vias are read too.
    assert_eq!(
        check["coverage"],
        json!({
            "pad_count": 4, "layers": ["F.Cu"],
            "via_count": 2, "track_count": 1, "arc_count": 0
        })
    );
    assert_eq!(routed.sent("CreateItems"), 1);
}

/// The track is tested at its width: R6 pad 1 (NET_D_IN) is 1.25 mm from
/// the start of either L, and R7 pad 2 (no net) 1.25 mm from the
/// horizontal-first L's second segment.
#[tokio::test]
async fn the_track_is_tested_at_its_width() {
    let fits = route_with(
        Fault::None,
        "NET_D",
        ("R6", "2"),
        ("R7", "1"),
        json!({ "width": 2.4 }),
    )
    .await;
    assert!(!fits.is_error, "{:#}", fits.body);
    assert_eq!(fits.body["path"], "horizontal_first");

    let wide = route_with(
        Fault::None,
        "NET_D",
        ("R6", "2"),
        ("R7", "1"),
        json!({ "width": 2.6 }),
    )
    .await;
    wide.assert_refused_untouched("plan_blocked");
    assert_eq!(
        wide.body["error"]["reasons"],
        json!([
            "horizontal_first[0] (track on NET_D) touches R6 pad 1 (NET_D_IN) on F.Cu",
            "horizontal_first[1] (track on NET_D) touches R7 pad 2 (no net) on F.Cu"
        ])
    );
}

#[tokio::test]
async fn the_other_l_is_routed_when_the_one_drawn_first_is_blocked() {
    // The GND track at x = 108 crosses only the horizontal-first L.
    let routed = route("NET_B", ("R2", "2"), ("R3", "1")).await;
    assert!(!routed.is_error, "{:#}", routed.body);
    assert_eq!(routed.body["path"], "vertical_first");
    assert_eq!(
        routed.tracks(),
        [
            ((106.825, 117.5), (106.825, 122.5)),
            ((106.825, 122.5), (109.175, 122.5))
        ]
    );
    assert_eq!(routed.body["copper_check"]["status"], "clear");
    // One read of the board for both Ls.
    assert_eq!(routed.sent("GetBoundingBox"), 1);
}

#[tokio::test]
async fn both_ls_blocked_are_refused_with_the_first_ones_conflicts() {
    // A GND via sits on each L from R4 pad 2 to R5 pad 1.
    let routed = route("NET_C", ("R4", "2"), ("R5", "1")).await;
    routed.assert_refused_untouched("plan_blocked");
    assert_eq!(
        routed.body["error"]["reasons"],
        json!([format!(
            "horizontal_first[0] (track on NET_C) touches via {VIA_ON_HORIZONTAL_FIRST} (GND) on F.Cu"
        )])
    );
    assert_eq!(routed.body["copper_check"]["conflict_count"], 1);
    let message = routed.body["message"].as_str().unwrap();
    assert!(
        message.starts_with("route_pad_to_pad refused: the L drawn horizontal first from R4 pad 2"),
        "{message}"
    );
    assert!(
        message.contains("the L drawn vertical first has 1 conflict too"),
        "{message}"
    );
}

#[tokio::test]
async fn a_check_that_cannot_complete_is_plan_blocked_without_copper() {
    let routed = route_with(
        Fault::RefusePadShapes,
        "NET_D",
        ("R6", "2"),
        ("R7", "1"),
        json!({}),
    )
    .await;
    routed.assert_refused_untouched("plan_blocked");
    let message = routed.body["message"].as_str().unwrap();
    assert!(
        message.starts_with("The track was not written: the copper check could not complete"),
        "{message}"
    );
}

#[tokio::test]
async fn a_busy_kicad_keeps_its_retry_guidance_through_the_copper_check() {
    let routed = route_with(
        Fault::BusyBoxes,
        "NET_D",
        ("R6", "2"),
        ("R7", "1"),
        json!({}),
    )
    .await;
    assert!(routed.is_error, "{}", routed.body);
    let recovery = &routed.body["recovery"];
    assert_eq!(
        recovery["evidence"]["status"], "AS_BUSY",
        "{:#}",
        routed.body
    );
    assert_eq!(recovery["mutation_outcome"], "none");
    assert_eq!(recovery["retry_safe"], true);
    assert_eq!(routed.sent("CreateItems"), 0);
}
