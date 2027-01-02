//! `plan_zone_stitching` against `tests/fixtures/zone_stitching_kicad10`, a
//! board kicad-cli filled and saved. Its README lists what KiCad's own DRC
//! says about it: two GND pieces are unconnected (the B.Cu piece around U1
//! and the small B.Cu zone around U2), the B.Cu piece walled in around the
//! via at (110, 60) is not. The geometry the assertions measure against is the
//! generator's, not this module's.

use super::*;

use crate::tools::ServerConfig;

const FIXTURE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/zone_stitching_kicad10.kicad_pcb");
const NETCLASS_PROJECT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro");

/// The SIG track on F.Cu across the island around U1, width 0.25.
const F_SIG_TRACK: (P, P, f64) = ((118.0, 60.0), (132.0, 60.0), 0.25);
/// The B.Cu SIG walls of the island around U1, width 0.25.
const U1_WALLS: [(P, P); 4] = [
    ((120.0, 55.0), (130.0, 55.0)),
    ((130.0, 55.0), (130.0, 65.0)),
    ((130.0, 65.0), (120.0, 65.0)),
    ((120.0, 65.0), (120.0, 55.0)),
];
/// U1's pads on B.Cu: 0.8 mm squares, GND then SIG.
const U1_PADS: [P; 2] = [(124.2, 62.5), (125.8, 62.5)];
/// U2's pads on B.Cu: 0.6 mm squares, GND then SIG.
const U2_PADS: [P; 2] = [(144.0, 65.0), (144.0, 68.0)];

fn board_in_temp_dir() -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("zone_stitching.kicad_pcb", FIXTURE)
}

/// An IPC address no KiCad listens on. Left empty, the client would read
/// `KICAD_API_SOCKET`, and a test run from inside KiCad would reach a live
/// editor.
const UNREACHABLE_IPC: &str = "ipc:///nonexistent-copperpour-zone-stitching-test.sock";

async fn served(arguments: Value) -> (bool, Value) {
    let handler = crate::test_handler(ServerConfig {
        // Unreachable, whatever KICAD_API_SOCKET says: no KiCad is consulted,
        // and `auto` falls back to the file.
        ipc_address: UNREACHABLE_IPC.into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "plan_zone_stitching", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == json!(true),
        serde_json::from_str(text).unwrap(),
    )
}

fn island_holding<'a>(body: &'a Value, pad: &str) -> &'a Value {
    body["islands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|island| island["pads"].as_array().unwrap().contains(&json!(pad)))
        .unwrap_or_else(|| panic!("no island holds {pad}: {body:#}"))
}

fn point(value: &Value) -> P {
    (value["x"].as_f64().unwrap(), value["y"].as_f64().unwrap())
}

/// Distance from `p` to an axis-aligned square pad of side `side` at `c`.
fn square_dist(p: P, c: P, side: f64) -> f64 {
    let h = side / 2.0;
    ((p.0 - c.0).abs() - h)
        .max(0.0)
        .hypot(((p.1 - c.1).abs() - h).max(0.0))
}

#[tokio::test]
async fn connected_pour_reports_no_islands() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) =
        served(json!({ "board": board, "net": "VCC", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["zone_count"], 1);
    assert_eq!(body["group_count"], 1);
    assert_eq!(body["island_count"], 0);
    assert_eq!(body["plan"], json!({ "tracks": [], "vias": [] }));
    assert_eq!(body["sources"]["board"], "saved_board");
}

#[tokio::test]
async fn island_joined_only_through_a_via_is_not_an_island() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["net"], "GND");
    assert_eq!(body["status"], "islands_found");
    // Six filled pieces in the file, five of them GND.
    assert_eq!(body["fill_piece_count"], 5, "{body:#}");
    // The main group is the F.Cu pour, the outer B.Cu pour (through J1's pin)
    // and the walled-in B.Cu piece around the via at (110, 60).
    assert_eq!(body["main_group"]["piece_count"], 3, "{body:#}");
    assert_eq!(body["main_group"]["layers"], json!(["F.Cu", "B.Cu"]));
    assert_eq!(body["island_count"], 2, "{body:#}");
    for island in body["islands"].as_array().unwrap() {
        let b = &island["bbox"];
        let walled_in_by_via = b["min_x"].as_f64().unwrap() < 115.0
            && b["max_x"].as_f64().unwrap() > 105.0
            && b["min_y"].as_f64().unwrap() < 65.0;
        assert!(
            !walled_in_by_via,
            "the via-joined piece was reported: {island:#}"
        );
    }
}

#[tokio::test]
async fn real_island_gets_a_via_clear_of_other_nets() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    let island = island_holding(&body, "U1.1");
    assert_eq!(island["layers"], json!(["B.Cu"]));
    assert_eq!(island["isolation"]["kind"], "no_layer_change");
    let proposal = &island["proposal"];
    assert_eq!(proposal["kind"], "via", "{island:#}");
    // No project file: KiCad's Default class applies (0.6 / 0.3, clearance 0.2).
    assert_eq!(body["rules"]["source"], "kicad_defaults");
    let via = &proposal["via"];
    assert_eq!(via["size"], 0.6);
    assert_eq!(via["drill"], 0.3);
    assert_eq!(via["net"], "GND");
    let at = point(&via["position"]);
    let (r, clearance) = (0.3, 0.2);
    // Inside the walls, so inside the island.
    assert!(
        at.0 > 120.125 + r && at.0 < 129.875 - r && at.1 > 55.125 + r && at.1 < 64.875 - r,
        "{at:?}"
    );
    let (a, b, w) = F_SIG_TRACK;
    assert!(
        point_segment_distance(at, a, b) - w / 2.0 >= r + clearance - 1e-9,
        "{at:?} too near the F.Cu SIG track"
    );
    for (a, b) in U1_WALLS {
        assert!(
            point_segment_distance(at, a, b) - 0.125 >= r + clearance - 1e-9,
            "{at:?} too near a wall"
        );
    }
    for pad in U1_PADS {
        assert!(
            square_dist(at, pad, 0.8) >= r + clearance - 1e-9,
            "{at:?} too near a U1 pad"
        );
    }
    // The plan carries it in apply_copper's shape.
    assert!(body["plan"]["vias"].as_array().unwrap().contains(via));
}

#[tokio::test]
async fn island_too_small_for_a_via_gets_a_track_and_a_via() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board })).await;
    assert!(!is_error, "{body:#}");
    // `auto` with KiCad unreachable read the file and says so.
    assert_eq!(body["source_evidence"]["board_state"], "saved_board");
    let island = island_holding(&body, "U2.1");
    let proposal = &island["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{island:#}");
    let track = &proposal["track"];
    assert_eq!(point(&track["start"]), U2_PADS[0]);
    assert_eq!(track["layer"], "B.Cu");
    assert_eq!(track["width"], 0.2);
    assert_eq!(track["net"], "GND");
    let at = point(&proposal["via"]["position"]);
    assert_eq!(point(&track["end"]), at);
    assert!(dist(at, U2_PADS[0]) <= TRACK_REACH_MM);
    for pad in U2_PADS {
        assert!(
            square_dist(at, pad, 0.6) >= 0.3 + 0.2 - 1e-9,
            "{at:?} too near a U2 pad"
        );
    }
    // The track keeps clear of U2's SIG pad, and the via of the VCC pour's
    // zone (140..150 x 72..80), which main GND fill does not cover.
    assert!(
        ring_seg_dist(
            &rounded_rect(0.6, 0.6, 0.0)
                .iter()
                .map(|(x, y)| (x + U2_PADS[1].0, y + U2_PADS[1].1))
                .collect::<Vec<_>>(),
            U2_PADS[0],
            at
        ) >= 0.1 + 0.2 - 1e-9
    );
    assert!(at.1 + 0.3 < 72.0, "{at:?} in the VCC zone");
    assert_eq!(body["plan"]["tracks"], json!([track]));
    assert_eq!(body["plan"]["vias"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn island_with_no_room_for_the_via_is_unresolved_with_a_reason() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({
        "board": board,
        "board_source": "saved",
        "via_diameter_mm": 6,
        "via_drill_mm": 3,
    }))
    .await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["island_count"], 2);
    assert_eq!(body["unresolved_count"], 2, "{body:#}");
    assert_eq!(body["rules"]["via_size_source"], "argument");
    assert_eq!(body["plan"], json!({ "tracks": [], "vias": [] }));
    // apply_copper refuses an empty plan: the note does not send it there.
    let note = body["note"].as_str().unwrap();
    assert!(note.contains("nothing to apply"), "{note}");
    assert!(!note.contains("apply_copper"), "{note}");
    let island = island_holding(&body, "U2.1");
    assert_eq!(island["proposal"]["kind"], "unresolved");
    let reason = island["proposal"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("6 mm via") && reason.contains("U2.1"),
        "{reason}"
    );
}

#[tokio::test]
async fn net_with_no_zones_returns_a_clear_result() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) =
        served(json!({ "board": board, "net": "SIG", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["status"], "no_zones");
    assert_eq!(body["zone_count"], 0);
    assert_eq!(body["island_count"], 0);
    assert!(
        body["note"]
            .as_str()
            .unwrap()
            .contains("no zone on net 'SIG'")
    );
}

#[tokio::test]
async fn net_class_sets_via_size_and_clearance() {
    let (_dir, board) = board_in_temp_dir();
    write_power_class_project(&board, |_| {});

    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["rules"]["source"], "project_file");
    assert_eq!(body["rules"]["net_class"], "Power");
    let via = &island_holding(&body, "U1.1")["proposal"]["via"];
    assert_eq!(via["size"], 0.8);
    assert_eq!(via["drill"], 0.4);
    let at = point(&via["position"]);
    let (a, b, w) = F_SIG_TRACK;
    assert!(
        point_segment_distance(at, a, b) - w / 2.0 >= 0.4 + 0.3 - 1e-9,
        "{at:?}"
    );
}

#[test]
fn fractured_fill_bridges_are_inside_not_boundary() {
    // A 10 x 10 square with a 2 x 2 hole, written as KiCad fractures it: the
    // hole joined to the outline by a zero-width bridge along y = 5.
    let ring = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 10.0),
        (0.0, 10.0),
        (0.0, 5.0),
        (4.0, 5.0),
        (4.0, 6.0),
        (6.0, 6.0),
        (6.0, 4.0),
        (4.0, 4.0),
        (4.0, 5.0),
        (0.0, 5.0),
    ];
    let region = Region::new(vec![ring]).unwrap();
    assert!((region.area - 96.0).abs() < 1e-9);
    assert!(!region.contains((5.0, 5.0)), "inside the hole");
    assert!(
        region.holds_disc((2.0, 5.0), 1.0),
        "the bridge is not boundary"
    );
    assert!(!region.holds_disc((3.5, 5.0), 1.0), "the hole is");
}

/// The live reader, against a KiCad double holding the board: a GND zone on
/// both layers whose B.Cu fill is two pieces, the left one joined to F.Cu by
/// a via, and a SIG track on F.Cu across the right one.
#[tokio::test]
async fn live_board_is_read_over_ipc() {
    let body = live_board_body(None, &[]).await;
    assert_eq!(body["sources"]["board"], "ipc", "{body:#}");
    assert_eq!(body["fill_piece_count"], 3);
    assert_eq!(body["main_group"]["piece_count"], 2, "{body:#}");
    assert_eq!(body["island_count"], 1);
    let island = &body["islands"][0];
    assert_eq!(island["layers"], json!(["B.Cu"]));
    assert_eq!(island["bbox"]["min_x"], 11.0);
    assert_eq!(island["isolation"]["kind"], "no_connections");
    let at = point(&island["proposal"]["via"]["position"]);
    assert!(at.0 >= 11.3 && at.0 <= 19.7, "{at:?}");
    assert!(
        (at.1 - 10.0).abs() >= 0.125 + 0.3 + 0.2 - 1e-9,
        "{at:?} too near the SIG track"
    );
}

/// The same board, its via one KiCad says has no copper on B.Cu (it leaves
/// unconnected layers bare): the left B.Cu piece is not joined through it.
#[tokio::test]
async fn a_live_via_layer_kicad_leaves_bare_joins_no_fill() {
    use kiapi::board::types::BoardLayer;
    let body = live_board_body(Some("via-1"), &[BoardLayer::BlBCu]).await;
    assert_eq!(body["main_group"]["piece_count"], 1, "{body:#}");
    assert_eq!(body["island_count"], 2, "{body:#}");
    // Present on F.Cu, or not answered, the via still joins the F.Cu fill.
    let body = live_board_body(Some("via-1"), &[]).await;
    assert_eq!(body["island_count"], 1, "{body:#}");
}

/// The answer for the board `live_board_is_read_over_ipc` describes, its via
/// given `via_id`, and KiCad answering that the via has no copper on `bare`.
async fn live_board_body(via_id: Option<&str>, bare: &[kiapi::board::types::BoardLayer]) -> Value {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let mm = |v: f64| (v * 1e6).round() as i64;
    let vec2 = |x: f64, y: f64| common::Vector2 {
        x_nm: mm(x),
        y_nm: mm(y),
    };
    let square = |x0: f64, y0: f64, x1: f64, y1: f64| common::PolygonWithHoles {
        outline: Some(common::PolyLine {
            nodes: [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .into_iter()
                .map(|(x, y)| common::PolyLineNode {
                    geometry: Some(common::poly_line_node::Geometry::Point(vec2(x, y))),
                })
                .collect(),
            closed: true,
        }),
        holes: Vec::new(),
    };
    let gnd = || {
        Some(board::Net {
            name: "GND".into(),
            ..Default::default()
        })
    };
    let zone = board::Zone {
        r#type: board::ZoneType::ZtCopper as i32,
        layers: vec![
            board::BoardLayer::BlFCu as i32,
            board::BoardLayer::BlBCu as i32,
        ],
        name: "gnd".into(),
        settings: Some(board::zone::Settings::CopperSettings(
            board::CopperZoneSettings {
                net: gnd(),
                ..Default::default()
            },
        )),
        filled: true,
        filled_polygons: vec![
            board::ZoneFilledPolygons {
                layer: board::BoardLayer::BlFCu as i32,
                shapes: Some(common::PolySet {
                    polygons: vec![square(0.0, 0.0, 20.0, 20.0)],
                }),
            },
            board::ZoneFilledPolygons {
                layer: board::BoardLayer::BlBCu as i32,
                shapes: Some(common::PolySet {
                    polygons: vec![square(0.0, 0.0, 9.0, 20.0), square(11.0, 0.0, 20.0, 20.0)],
                }),
            },
        ],
        ..Default::default()
    };
    let via = board::Via {
        position: Some(vec2(5.0, 10.0)),
        pad_stack: Some(board::PadStack {
            drill: Some(board::DrillProperties {
                start_layer: board::BoardLayer::BlFCu as i32,
                end_layer: board::BoardLayer::BlBCu as i32,
                diameter: Some(vec2(0.3, 0.3)),
                ..Default::default()
            }),
            copper_layers: vec![board::PadStackLayer {
                layer: board::BoardLayer::BlFCu as i32,
                size: Some(vec2(0.6, 0.6)),
                ..Default::default()
            }],
            ..Default::default()
        }),
        net: gnd(),
        id: via_id.map(|id| common::Kiid { value: id.into() }),
        ..Default::default()
    };
    let presence = kiapi::board::commands::PadstackPresenceResponse {
        entries: [board::BoardLayer::BlFCu, board::BoardLayer::BlBCu]
            .into_iter()
            .map(|layer| kiapi::board::commands::PadstackPresenceEntry {
                item: via_id.map(|id| common::Kiid { value: id.into() }),
                layer: layer as i32,
                presence: if bare.contains(&layer) {
                    kiapi::board::commands::PadstackPresence::PspNotPresent
                } else {
                    kiapi::board::commands::PadstackPresence::PspPresent
                } as i32,
            })
            .collect(),
    };
    let track = board::Track {
        start: Some(vec2(11.0, 10.0)),
        end: Some(vec2(20.0, 10.0)),
        width: Some(common::Distance { value_nm: mm(0.25) }),
        layer: board::BoardLayer::BlFCu as i32,
        net: Some(board::Net {
            name: "SIG".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let items = vec![
        pack_any(&zone, "kiapi.board.types.Zone"),
        pack_any(&via, "kiapi.board.types.Via"),
        pack_any(&track, "kiapi.board.types.Track"),
    ];

    let (_dir, board_path) = board_in_temp_dir();
    let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(
        &board_path,
        move |command| {
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                return Some(pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        copper_layer_count: 2,
                        layers: vec![
                            board::BoardLayer::BlFCu as i32,
                            board::BoardLayer::BlBCu as i32,
                            board::BoardLayer::BlEdgeCuts as i32,
                        ],
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ));
            }
            if command.type_url.ends_with("GetItems") {
                return Some(pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: common::ItemRequestStatus::IrsOk as i32,
                        items: items.clone(),
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if command.type_url.ends_with("CheckPadstackPresenceOnLayers") {
                return Some(pack_any(
                    &presence,
                    "kiapi.board.commands.PadstackPresenceResponse",
                ));
            }
            None
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "plan_zone_stitching", "arguments": { "board": board_path, "board_source": "live" } }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_ne!(result["isError"], json!(true), "{body:#}");
    body
}

/// KiCad leaving a custom pad out of its outline reply costs that pad's
/// outline, not the read: the board is still planned, with the pad drawn as
/// its anchor and the answer partial.
#[tokio::test]
async fn a_custom_pad_kicad_does_not_outline_leaves_the_answer_partial() {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let vec2 = |x: f64, y: f64| common::Vector2 {
        x_nm: (x * 1e6).round() as i64,
        y_nm: (y * 1e6).round() as i64,
    };
    let gnd = || {
        Some(board::Net {
            name: "GND".into(),
            ..Default::default()
        })
    };
    let zone = board::Zone {
        r#type: board::ZoneType::ZtCopper as i32,
        layers: vec![board::BoardLayer::BlFCu as i32],
        name: "gnd".into(),
        settings: Some(board::zone::Settings::CopperSettings(
            board::CopperZoneSettings {
                net: gnd(),
                ..Default::default()
            },
        )),
        filled: true,
        filled_polygons: vec![board::ZoneFilledPolygons {
            layer: board::BoardLayer::BlFCu as i32,
            shapes: Some(common::PolySet {
                polygons: vec![common::PolygonWithHoles {
                    outline: Some(common::PolyLine {
                        nodes: [(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)]
                            .into_iter()
                            .map(|(x, y)| common::PolyLineNode {
                                geometry: Some(common::poly_line_node::Geometry::Point(vec2(x, y))),
                            })
                            .collect(),
                        closed: true,
                    }),
                    holes: Vec::new(),
                }],
            }),
        }],
        ..Default::default()
    };
    let pad = board::Pad {
        id: Some(common::Kiid {
            value: "pad-1".into(),
        }),
        number: "1".into(),
        position: Some(vec2(10.0, 10.0)),
        r#type: board::PadType::PtSmd as i32,
        net: gnd(),
        pad_stack: Some(board::PadStack {
            r#type: board::PadStackType::PstNormal as i32,
            layers: vec![board::BoardLayer::BlFCu as i32],
            copper_layers: vec![board::PadStackLayer {
                layer: board::BoardLayer::BlFCu as i32,
                shape: board::PadStackShape::PssCustom as i32,
                size: Some(vec2(0.5, 0.5)),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let footprint = board::FootprintInstance {
        position: Some(vec2(10.0, 10.0)),
        definition: Some(board::Footprint {
            items: vec![pack_any(&pad, "kiapi.board.types.Pad")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let items = vec![
        pack_any(&zone, "kiapi.board.types.Zone"),
        pack_any(&footprint, "kiapi.board.types.FootprintInstance"),
    ];
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asked_in = asked.clone();
    let shapes = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shapes_in = shapes.clone();
    let (_dir, board_path) = board_in_temp_dir();
    let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(
        &board_path,
        move |command| {
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                return Some(pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        copper_layer_count: 2,
                        layers: vec![
                            board::BoardLayer::BlFCu as i32,
                            board::BoardLayer::BlBCu as i32,
                        ],
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ));
            }
            if command.type_url.ends_with("GetItems") {
                use prost::Message;
                let request =
                    kiapi::common::commands::GetItems::decode(command.value.as_slice()).unwrap();
                // Board graphics are asked for (the board's edge and copper
                // shapes are among them), and copper text.
                shapes_in.store(
                    [
                        common::KiCadObjectType::KotPcbShape,
                        common::KiCadObjectType::KotPcbText,
                        common::KiCadObjectType::KotPcbTextbox,
                        common::KiCadObjectType::KotPcbDimension,
                    ]
                    .iter()
                    .all(|k| request.types.contains(&(*k as i32))),
                    std::sync::atomic::Ordering::SeqCst,
                );
                return Some(pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: common::ItemRequestStatus::IrsOk as i32,
                        items: items.clone(),
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if command.type_url.ends_with("GetPadShapeAsPolygon") {
                asked_in.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // Asked for pad-1, KiCad answers no pad.
                return Some(pack_any(
                    &kiapi::board::commands::PadShapeAsPolygonResponse::default(),
                    "kiapi.board.commands.PadShapeAsPolygonResponse",
                ));
            }
            None
        },
    );
    let handler = crate::test_handler(ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "plan_zone_stitching", "arguments": { "board": board_path, "board_source": "live" } }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_ne!(result["isError"], json!(true), "{body:#}");
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "{body:#}"
    );
    assert!(
        shapes.load(std::sync::atomic::Ordering::SeqCst),
        "board shapes or text not read"
    );
    assert_eq!(body["sources"]["board"], "ipc", "{body:#}");
    assert_eq!(body["fill_piece_count"], 1, "{body:#}");
    assert_eq!(body["coverage"]["status"], "partial", "{body:#}");
    assert!(
        body["approximated_pads"]
            .as_object()
            .unwrap()
            .keys()
            .any(|k| k.contains("KiCad gave no outline")),
        "{body:#}"
    );
}

/// The fixture with a rule area keeping vias out of the top of U1's island,
/// in the form KiCad writes one (copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb);
/// the real-KiCad test resaves it with kicad-cli.
fn with_via_keepout() -> String {
    let keepout = "\t(zone\n\t\t(net 0)\n\t\t(net_name \"\")\n\t\t(layers \"F.Cu\" \"B.Cu\")\n\
        \t\t(uuid \"5d2bb4f4-1c57-4c55-9a43-0b2b7d0f3a11\")\n\t\t(hatch full 0.5)\n\
        \t\t(connect_pads\n\t\t\t(clearance 0)\n\t\t)\n\t\t(min_thickness 0.25)\n\
        \t\t(keepout\n\t\t\t(tracks allowed)\n\t\t\t(vias not_allowed)\n\t\t\t(pads allowed)\n\
        \t\t\t(copperpour allowed)\n\t\t\t(footprints allowed)\n\t\t)\n\
        \t\t(polygon\n\t\t\t(pts\n\t\t\t\t(xy 119 54) (xy 131 54) (xy 131 60.9) (xy 119 60.9)\n\t\t\t)\n\t\t)\n\t)\n";
    let end = FIXTURE.rfind(')').unwrap();
    format!("{}{keepout}{}", &FIXTURE[..end], &FIXTURE[end..])
}

/// U1's island proposal on `board`, checked to be below the keep-out.
async fn assert_via_below_the_keepout(board: &Path) {
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    let proposal = &island_holding(&body, "U1.1")["proposal"];
    assert_eq!(proposal["kind"], "via", "{proposal:#}");
    let at = point(&proposal["via"]["position"]);
    assert!(at.1 - 0.3 >= 60.9 - 1e-9, "{at:?} inside the via keep-out");
    for pad in U1_PADS {
        assert!(
            square_dist(at, pad, 0.8) >= 0.3 + 0.2 - 1e-9,
            "{at:?} too near a U1 pad"
        );
    }
}

#[tokio::test]
async fn via_keepout_moves_the_proposal_out_of_the_rule_area() {
    let (_dir, board) = board_in_temp_dir();
    std::fs::write(&board, with_via_keepout()).unwrap();
    assert_via_below_the_keepout(&board).await;
}

/// KiCad's project file with GND assigned to its Power class (via 0.8 / 0.4,
/// clearance 0.3), written beside `board`.
fn write_power_class_project(board: &Path, edit: impl FnOnce(&mut Value)) -> PathBuf {
    let mut project: Value = serde_json::from_str(NETCLASS_PROJECT).unwrap();
    project["net_settings"]["netclass_patterns"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "netclass": "Power", "pattern": "GND" }));
    edit(&mut project);
    let path = board.with_extension("kicad_pro");
    std::fs::write(&path, project.to_string()).unwrap();
    path
}

/// The fixture with zone `name` as KiCad stores an unfilled zone: no
/// `filled_polygon`, and `fill` without `yes`.
fn with_unfilled_zone(name: &str) -> String {
    let marker = format!("(name \"{name}\")");
    let named = FIXTURE.find(&marker).unwrap();
    let start = FIXTURE[..named].rfind("\t(zone\n").unwrap();
    let end = start + FIXTURE[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
    let mut zone = FIXTURE[start..end].replacen("(fill yes", "(fill", 1);
    while let Some(at) = zone.find("\t\t(filled_polygon\n") {
        let close = at + zone[at..].find("\n\t\t)\n").unwrap() + "\n\t\t)\n".len();
        zone.replace_range(at..close, "");
    }
    assert!(!zone.contains("filled_polygon"), "{zone}");
    format!("{}{zone}{}", &FIXTURE[..start], &FIXTURE[end..])
}

#[tokio::test]
async fn the_fixture_is_answered_with_complete_coverage() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(
        body["coverage"],
        json!({ "status": "complete", "gaps": [] }),
        "{body:#}"
    );
    assert_eq!(body["unfilled_zones"], json!([]));
}

#[tokio::test]
async fn an_unfilled_zone_makes_the_answer_partial() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("zone_stitching.kicad_pcb");

    // GND: the small zone around U2 is unfilled, so its island is not seen;
    // the U1 island still is, and the answer says what it did not check.
    std::fs::write(&board, with_unfilled_zone("gnd_back_small")).unwrap();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["status"], "islands_found");
    assert_eq!(body["island_count"], 1, "{body:#}");
    island_holding(&body, "U1.1");
    assert_eq!(body["unfilled_zones"], json!(["gnd_back_small"]));
    assert_eq!(
        body["coverage"],
        json!({ "status": "partial", "gaps": ["unfilled_zones"] })
    );
    assert!(body["note"].as_str().unwrap().contains("gnd_back_small"));

    // VCC: its only zone is unfilled, so nothing was checked.
    std::fs::write(&board, with_unfilled_zone("vcc_front")).unwrap();
    let (is_error, body) =
        served(json!({ "board": board, "net": "VCC", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["status"], "zones_unfilled", "{body:#}");
    assert_eq!(body["group_count"], 0);
    assert_eq!(body["coverage"]["status"], "partial");
}

#[tokio::test]
async fn a_net_class_whose_drill_is_not_smaller_than_its_via_blocks_the_plan() {
    let (_dir, board) = board_in_temp_dir();
    write_power_class_project(&board, |project| {
        project["net_settings"]["classes"][1]["via_drill"] = json!(0.8);
    });
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert_eq!(
        body["error"]["reasons"],
        json!([
            "net class 'Power': the via drill (0.8 mm) must be smaller than its diameter (0.8 mm)"
        ])
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("pass via_diameter_mm and via_drill_mm")
    );

    // A caller's size overrides the class, and a caller's size that is not
    // larger than the class drill names that argument.
    let (is_error, body) = served(json!({
        "board": board, "board_source": "saved",
        "via_diameter_mm": 1.0, "via_drill_mm": 0.5,
    }))
    .await;
    assert!(!is_error, "{body:#}");
    assert_eq!(
        island_holding(&body, "U1.1")["proposal"]["via"]["size"],
        1.0
    );
    let (is_error, body) = served(json!({
        "board": board, "board_source": "saved", "via_diameter_mm": 0.7,
    }))
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "via_diameter_mm");

    // The project's own minimum drill: a class drill under it blocks the
    // plan, and a caller's drill under it is refused naming the rule.
    write_power_class_project(&board, |project| {
        project["board"]["design_settings"]["rules"]["min_through_hole_diameter"] = json!(0.5);
    });
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert!(
        body["error"]["reasons"][0]
            .as_str()
            .unwrap()
            .contains("min_through_hole_diameter 0.5"),
        "{body:#}"
    );
    write_power_class_project(&board, |_| {});
    let (is_error, body) = served(json!({
        "board": board, "board_source": "saved", "via_diameter_mm": 0.6, "via_drill_mm": 0.2,
    }))
    .await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["field"], "via_drill_mm", "{body:#}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("min_through_hole_diameter 0.3")
    );
}

/// Every expected refusal through the served `tools/call`, each with its
/// typed kind. An unexpected failure proves capture is live before the
/// refusals run. No refusal adds a capture.
#[tokio::test]
async fn served_refusals_are_typed_and_add_no_issue_report() {
    let dir = tempfile::tempdir().unwrap();
    let handler = crate::test_handler(ServerConfig {
        ipc_address: UNREACHABLE_IPC.into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let call = |arguments: Value| {
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "plan_zone_stitching", "arguments": arguments }
                }))
                .await
                .unwrap();
            let result = response.result.unwrap();
            let body: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(result["isError"], json!(true), "{body:#}");
            body
        }
    };
    let board_at = |name: &str, text: &[u8]| {
        let sub = dir.path().join(name);
        std::fs::create_dir(&sub).unwrap();
        let board = sub.join("board.kicad_pcb");
        std::fs::write(&board, text).unwrap();
        board
    };

    // Unexpected: a project "file" that is a directory is not a refusal this
    // tool expects, so it stays a reportable handler_error.
    let odd = board_at("project_is_a_directory", FIXTURE.as_bytes());
    std::fs::create_dir(odd.with_extension("kicad_pro")).unwrap();
    let body = call(json!({ "board": odd, "board_source": "saved" })).await;
    assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
    let captured = {
        let pending = reporter.captured();
        assert_eq!(pending.len(), 1, "capture is not live");
        assert_eq!(pending[0].error_kind, "handler_error");
        pending[0].clone()
    };

    let good = board_at("good", FIXTURE.as_bytes());
    let missing = dir.path().join("missing").join("board.kicad_pcb");
    let directory = dir.path().join("directory.kicad_pcb");
    std::fs::create_dir(&directory).unwrap();
    let not_utf8 = board_at("not_utf8", b"(kicad_pcb (version 20260206) \xff\xfe)");
    // Cut off mid-board, as a save interrupted halfway leaves it.
    let truncated = board_at("truncated", &FIXTURE.as_bytes()[..FIXTURE.len() / 2]);
    let schematic = board_at("schematic", b"(kicad_sch (version 20250114))\n");
    let bad_json = board_at("bad_json", FIXTURE.as_bytes());
    std::fs::write(bad_json.with_extension("kicad_pro"), "{ \"net_settings\": ").unwrap();
    let bad_bytes = board_at("bad_project_bytes", FIXTURE.as_bytes());
    std::fs::write(bad_bytes.with_extension("kicad_pro"), b"{\"a\": \"\xff\"}").unwrap();
    // JSON, but not a project.
    let not_a_project = board_at("not_a_project", FIXTURE.as_bytes());
    std::fs::write(not_a_project.with_extension("kicad_pro"), "[]").unwrap();
    let blocked = board_at("blocked", FIXTURE.as_bytes());
    write_power_class_project(&blocked, |project| {
        project["net_settings"]["classes"][1]["via_drill"] = json!(0.9);
    });

    let body = call(json!({ "board": missing })).await;
    assert_eq!(body["error"]["kind"], "file_not_found", "{body:#}");
    assert_eq!(body["error"]["path"], missing.display().to_string());

    let body = call(json!({ "board": directory })).await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "board");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("expected a .kicad_pcb file")
    );

    for (board, reason_part) in [
        (&not_utf8, "UTF-8"),
        (&truncated, "malformed"),
        (&schematic, "not a kicad_pcb document"),
    ] {
        let body = call(json!({ "board": board, "board_source": "saved" })).await;
        assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
        let canonical = board.canonicalize().unwrap();
        assert_eq!(body["error"]["path"], canonical.display().to_string());
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(reason_part), "{reason}");
        // A parse error quotes a bounded excerpt, not the rest of the board.
        assert!(reason.len() < 400, "{} bytes: {reason}", reason.len());
    }

    for (board, reason_part) in [
        (&bad_json, "malformed_json"),
        (&bad_bytes, "UTF-8"),
        (&not_a_project, "not_a_project"),
    ] {
        let body = call(json!({ "board": board, "board_source": "saved" })).await;
        assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
        let project = board.canonicalize().unwrap().with_extension("kicad_pro");
        assert_eq!(body["error"]["path"], project.display().to_string());
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(reason_part), "{reason}");
    }

    let body = call(json!({ "board": blocked, "board_source": "saved" })).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert_eq!(
        body["error"]["reasons"],
        json!([
            "net class 'Power': the via drill (0.9 mm) must be smaller than its diameter (0.8 mm)"
        ]),
        "{body:#}"
    );

    for (arguments, field, reason_part) in [
        (
            json!({ "board": good, "board_source": "saved", "net": "gnd" }),
            "net",
            "no net 'gnd'",
        ),
        // Refused before the board is read, not as a net the board lacks.
        (
            json!({ "board": good, "board_source": "saved", "net": "" }),
            "net",
            "non-empty",
        ),
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 0.4, "via_drill_mm": 0.4 }),
            "via_drill_mm",
            "smaller than its diameter",
        ),
        (
            json!({ "board": good, "board_source": "saved", "via_drill_mm": 0 }),
            "via_drill_mm",
            "less than or equal to the minimum of 0",
        ),
        // Smaller only in the 7th decimal: equal on the nanometre, as
        // apply_copper compares them.
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 0.6000002, "via_drill_mm": 0.6000001 }),
            "via_drill_mm",
            "smaller than its diameter",
        ),
        // Below the board's minimums (KiCad's: drill 0.3, via 0.5, ring 0.1).
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 0.6, "via_drill_mm": 0.2 }),
            "via_drill_mm",
            "min_through_hole_diameter 0.3",
        ),
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 0.45, "via_drill_mm": 0.3 }),
            "via_diameter_mm",
            "min_via_diameter 0.5",
        ),
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 0.55, "via_drill_mm": 0.4 }),
            "via_diameter_mm",
            "min_via_annular_width 0.1",
        ),
        // The schema bounds only the minimum; the handler bounds the maximum.
        (
            json!({ "board": good, "board_source": "saved", "via_diameter_mm": 30 }),
            "via_diameter_mm",
            "at most 25",
        ),
        (
            json!({ "board": good, "board_source": "sometimes" }),
            "board_source",
            "is not one of \"auto\", \"live\" or \"saved\"",
        ),
    ] {
        let body = call(arguments).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], field, "{body:#}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            !reason_part.is_empty() && reason.contains(reason_part),
            "{body:#}"
        );
    }

    // `live` with no reachable KiCad: the saved file is not substituted.
    let body = call(json!({ "board": good, "board_source": "live" })).await;
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
    assert!(
        !body["error"]["reason"].as_str().unwrap().is_empty()
            && body["message"]
                .as_str()
                .unwrap()
                .contains("board_source='live' requires the exact board open"),
        "{body:#}"
    );

    {
        let pending = reporter.captured();
        assert_eq!(pending.len(), 1, "a refusal added a report: {pending:#?}");
        assert_eq!(pending[0], captured);
    }
}

/// The fixture's two B.Cu GND zone outlines as KiCad saved them, as
/// (name, min x, min y, max x, max y). Read from the file, not the planner.
const FIXTURE_BACK_ZONES: [(&str, f64, f64, f64, f64); 2] = [
    ("gnd_back_small", 143.5, 64.2, 144.5, 65.8),
    ("gnd_back", 100.0, 50.0, 138.0, 80.0),
];

/// Every reported island piece carries the name of the zone whose outline
/// holds it; returns those names, sorted.
fn checked_piece_zones(body: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for island in body["islands"].as_array().unwrap() {
        for piece in island["pieces"].as_array().unwrap() {
            let b = &piece["bbox"];
            let (x0, y0, x1, y1) = (
                b["min_x"].as_f64().unwrap(),
                b["min_y"].as_f64().unwrap(),
                b["max_x"].as_f64().unwrap(),
                b["max_y"].as_f64().unwrap(),
            );
            let (name, ..) = FIXTURE_BACK_ZONES
                .iter()
                .find(|(_, a, b, c, d)| *a <= x0 && *b <= y0 && x1 <= *c && y1 <= *d)
                .unwrap_or_else(|| panic!("no B.Cu zone holds {piece:#}"));
            assert_eq!(piece["zone"], *name, "{piece:#}");
            names.push(name.to_string());
        }
    }
    names.sort();
    names
}

/// Every planned via is a through via from F.Cu to B.Cu as `apply_copper`
/// resolves it: no type means through, and through with no ends means
/// F.Cu–B.Cu. The DRC fixture writes each via as through, so a plan of any
/// other via must not get that far.
fn assert_through_vias(plan: &Value) {
    for via in plan["vias"].as_array().unwrap() {
        assert!(
            via["via_type"].is_null() || via["via_type"] == "through",
            "{via:#}"
        );
        let ends = (&via["start_layer"], &via["end_layer"]);
        assert!(
            (ends.0.is_null() && ends.1.is_null()) || (ends.0 == "F.Cu" && ends.1 == "B.Cu"),
            "{via:#}"
        );
    }
}

#[tokio::test]
async fn each_cut_off_piece_is_named_by_the_zone_it_was_poured_from() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(
        checked_piece_zones(&body),
        ["gnd_back", "gnd_back_small"],
        "{body:#}"
    );
}

/// KiCad itself is the oracle: its DRC names the same two cut-off GND
/// pieces as the tool, and after the tool's plan is written into the board
/// and the zones refilled, it reports no GND connection missing and no GND
/// item in any violation. With KiCad's defaults; with GND in a Power class
/// of larger vias and clearance, planned from KiCad's refill under that
/// class; and with MK1's rule area over U1's island. Run with
///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib pcb_zone_stitching -- --include-ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn kicad_drc_agrees_before_and_after_the_plan() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
    let gnd_items = |violations: &[crate::tools::cli::DrcViolation]| -> Vec<String> {
        violations
            .iter()
            .filter(|v| v.items.iter().any(|i| i.description.contains("[GND]")))
            .map(|v| {
                let items: Vec<&str> = v.items.iter().map(|i| i.description.as_str()).collect();
                format!("{}: {}", v.rule, items.join(" / "))
            })
            .collect()
    };

    let with_footprint = include_str!(
        "../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb"
    );
    for (case, text, with_project) in [
        ("defaults", FIXTURE, false),
        ("power class", FIXTURE, true),
        ("footprint rule area", with_footprint, false),
        ("copper graphics", COPPER_GRAPHICS, false),
    ] {
        let (_dir, board) = board_in_temp_dir();
        std::fs::write(&board, text).unwrap();
        if with_project {
            write_power_class_project(&board, |_| {});
            // The fixture was filled under KiCad's defaults. Refill it under
            // the Power class and save that, so the plan reads the copper
            // KiCad pours for that class.
            let report = board.with_extension("json");
            let status = std::process::Command::new(&cli)
                .args([
                    "pcb",
                    "drc",
                    "--refill-zones",
                    "--save-board",
                    "--format",
                    "json",
                    "-o",
                ])
                .arg(&report)
                .arg(&board)
                .status()
                .unwrap();
            assert!(status.success(), "{case}: kicad-cli refill failed");
        }
        let before = crate::tools::cli::run_drc(&cli, &board, false)
            .await
            .unwrap();
        let unconnected = gnd_items(before.unconnected_items.as_deref().unwrap());
        assert_eq!(unconnected.len(), 2, "{unconnected:#?}");
        assert!(unconnected.iter().any(|u| u.contains("'gnd_back_small'")));
        assert!(unconnected.iter().any(|u| u.contains("'gnd_back'")));
        let mut pre = gnd_items(&before.violations);
        if case == "footprint rule area" {
            // Not refilled since MK1 was placed: KiCad flags the old GND fill
            // under it. No other GND item is in a violation.
            let fill_only = |v: &crate::tools::cli::DrcViolation| {
                v.items
                    .iter()
                    .filter(|i| i.description.contains("[GND]"))
                    .all(|i| i.description.starts_with("Zone '"))
            };
            pre = gnd_items(
                &before
                    .violations
                    .iter()
                    .filter(|v| !fill_only(v))
                    .cloned()
                    .collect::<Vec<_>>(),
            );
        }
        assert!(pre.is_empty(), "{case}: {pre:#?}");

        let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["island_count"], 2, "{case}: {body:#}");
        assert_eq!(body["unresolved_count"], 0, "{case}: {body:#}");
        assert_eq!(
            checked_piece_zones(&body),
            ["gnd_back", "gnd_back_small"],
            "{case}: {body:#}"
        );
        // And each piece lies in the zone KiCad's DRC names for it. DRC
        // places a zone item at its outline's first corner, not in the cut-off
        // fill, so the item is tied to its zone by uuid: the piece must lie
        // inside the outline of a zone some unconnected GND item names with
        // the piece's label. Swap two labels and neither piece fits.
        let saved = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
        let outline_of = |uuid: &str| -> Option<BBox> {
            saved
                .find_all("zone")
                .into_iter()
                .find(|z| z.find_str("uuid") == Some(uuid))
                .and_then(|z| z.find("polygon"))
                .and_then(|p| p.find("pts"))
                .and_then(pts_ring)
                .and_then(BBox::of)
        };
        let named_outlines: Vec<(String, BBox)> = before
            .unconnected_items
            .as_deref()
            .unwrap()
            .iter()
            .flat_map(|v| &v.items)
            .filter(|i| i.description.contains("[GND]"))
            .filter_map(|i| {
                let name = i.description.strip_prefix("Zone '")?.split('\'').next()?;
                Some((name.to_string(), outline_of(i.uuid.as_deref()?)?))
            })
            .collect();
        assert!(named_outlines.len() >= 2, "{case}: {named_outlines:?}");
        for island in body["islands"].as_array().unwrap() {
            for piece in island["pieces"].as_array().unwrap() {
                let b = &piece["bbox"];
                let zone = piece["zone"].as_str().unwrap();
                assert!(
                    named_outlines.iter().any(|(name, o)| name == zone
                        && o.min_x <= b["min_x"].as_f64().unwrap()
                        && o.min_y <= b["min_y"].as_f64().unwrap()
                        && b["max_x"].as_f64().unwrap() <= o.max_x
                        && b["max_y"].as_f64().unwrap() <= o.max_y),
                    "{case}: piece {piece:#} is in no zone DRC names '{zone}': {named_outlines:?}"
                );
            }
        }
        assert_through_vias(&body["plan"]);
        let mut copper = String::new();
        for via in body["plan"]["vias"].as_array().unwrap() {
            let at = point(&via["position"]);
            copper += &format!(
                "\t(via\n\t\t(at {} {})\n\t\t(size {})\n\t\t(drill {})\n\t\t(layers \"F.Cu\" \"B.Cu\")\n\
                 \t\t(net \"{}\")\n\t\t(uuid \"{}\")\n\t)\n",
                at.0,
                at.1,
                via["size"],
                via["drill"],
                via["net"].as_str().unwrap(),
                uuid::Uuid::new_v4()
            );
        }
        for track in body["plan"]["tracks"].as_array().unwrap() {
            let (a, b) = (point(&track["start"]), point(&track["end"]));
            copper += &format!(
                "\t(segment\n\t\t(start {} {})\n\t\t(end {} {})\n\t\t(width {})\n\t\t(layer \"{}\")\n\
                 \t\t(net \"{}\")\n\t\t(uuid \"{}\")\n\t)\n",
                a.0,
                a.1,
                b.0,
                b.1,
                track["width"],
                track["layer"].as_str().unwrap(),
                track["net"].as_str().unwrap(),
                uuid::Uuid::new_v4()
            );
        }
        let saved = std::fs::read_to_string(&board).unwrap();
        let at = saved.find("\n\t(zone\n").unwrap() + 1;
        std::fs::write(&board, format!("{}{copper}{}", &saved[..at], &saved[at..])).unwrap();

        let after = crate::tools::cli::run_drc(&cli, &board, true)
            .await
            .unwrap();
        let unconnected = gnd_items(after.unconnected_items.as_deref().unwrap());
        assert!(unconnected.is_empty(), "{case}: {unconnected:#?}");
        // A via in MK1's rule area would be a violation naming the GND via.
        let violations = gnd_items(&after.violations);
        assert!(violations.is_empty(), "{case}: {violations:#?}");
    }

    // KiCad reads the rule area the keep-out test writes, and keeps it.
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("zone_stitching.kicad_pcb");
    std::fs::write(&board, with_via_keepout()).unwrap();
    crate::tools::cli::resave_board(&cli, &board).await.unwrap();
    assert!(
        std::fs::read_to_string(&board)
            .unwrap()
            .contains("(vias not_allowed)")
    );
    assert_via_below_the_keepout(&board).await;

    // KiCad keeps the unfilled form the coverage test writes, unfilled.
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("zone_stitching.kicad_pcb");
    std::fs::write(&board, with_unfilled_zone("gnd_back_small")).unwrap();
    crate::tools::cli::resave_board(&cli, &board).await.unwrap();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(
        body["unfilled_zones"],
        json!(["gnd_back_small"]),
        "{body:#}"
    );
}

/// The plan is `apply_copper`'s own argument shape: served `apply_copper`
/// takes it through its schema and request checks, and stops only at the
/// KiCad connection this test does not have.
#[tokio::test]
async fn the_plan_passes_apply_copper_request_checks() {
    let (_dir, board) = board_in_temp_dir();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    let plan = &body["plan"];
    assert_eq!(plan["vias"].as_array().unwrap().len(), 2, "{body:#}");
    assert_eq!(plan["tracks"].as_array().unwrap().len(), 1, "{body:#}");
    assert_through_vias(plan);

    let handler = crate::test_handler(ServerConfig {
        ipc_address: UNREACHABLE_IPC.into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let mut arguments = plan.clone();
    arguments["board"] = json!(board);
    arguments["dry_run"] = json!(true);
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "apply_copper", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let reply: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["error"]["kind"], "editor_unavailable", "{reply:#}");
}

// ─── Planner guards on small synthetic boards ────────────────────────────────
//
// Each board isolates one rule the KiCad-filled fixture cannot: the fixture's
// islands put their best via site where every rule already holds. These are
// built in memory, not read from a file, and measure the result against the
// board's own numbers.

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P> {
    vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
}

/// Distance from `p` to the axis-aligned rectangle, 0 inside it.
fn rect_dist(p: P, x0: f64, y0: f64, x1: f64, y1: f64) -> f64 {
    (x0 - p.0)
        .max(p.0 - x1)
        .max(0.0)
        .hypot((y0 - p.1).max(p.1 - y1).max(0.0))
}

fn fill(layer: &str, zone: &str, rings: Vec<Vec<P>>) -> Fill {
    Fill {
        layer: layer.to_string(),
        zone: zone.to_string(),
        region: Region::new(rings).unwrap(),
    }
}

fn pad(reference: &str, net: Option<&str>, center: P, outline: Vec<P>, layers: &[&str]) -> Pad {
    let outline: Vec<P> = outline
        .into_iter()
        .map(|(x, y)| (x + center.0, y + center.1))
        .collect();
    Pad {
        reference: reference.to_string(),
        number: "1".to_string(),
        net: net.map(str::to_string),
        center,
        layers: layers.iter().map(|l| l.to_string()).collect(),
        bbox: BBox::of(outline.iter().copied()).unwrap(),
        contact: outline.clone(),
        land_center: center,
        enclosed: false,
        flash: Vec::new(),
        outline,
        hole_r: None,
        slot_r: None,
        stack: None,
    }
}

/// A board of `copper` layers whose main GND fill is `main` on F.Cu.
fn board(copper: &[&str], main: Vec<Vec<P>>, nets: &[&str]) -> Model {
    Model {
        copper: copper.iter().map(|l| l.to_string()).collect(),
        fills: vec![fill("F.Cu", "main", main)],
        nets: nets.iter().map(|n| n.to_string()).collect(),
        net_zones: vec!["main".to_string(), "island".to_string()],
        ..Default::default()
    }
}

fn default_rules() -> Rules {
    Rules {
        source: "kicad_defaults",
        project: PathBuf::from("synthetic.kicad_pro"),
        classes: Vec::new(),
        patterns: Vec::new(),
        assignments: HashMap::new(),
        min_clearance: DEFAULT_MIN_CLEARANCE,
        hole_clearance: DEFAULT_HOLE_CLEARANCE,
        hole_to_hole: DEFAULT_HOLE_TO_HOLE,
        min_through_hole: DEFAULT_MIN_THROUGH_HOLE,
        min_via_diameter: DEFAULT_MIN_VIA_DIAMETER,
        min_via_annular_width: DEFAULT_MIN_VIA_ANNULAR_WIDTH,
        min_track_width: DEFAULT_MIN_TRACK_WIDTH,
        copper_edge_clearance: DEFAULT_COPPER_EDGE_CLEARANCE,
        max_error: DEFAULT_MAX_ERROR,
    }
}

/// The plan for GND with the class's own via size (0.6 / 0.3 by default).
fn plan_gnd(model: &Model, rules: &Rules) -> Value {
    let resolved = rules.resolve(Some("GND"));
    plan(
        model,
        "GND",
        rules,
        &resolved,
        resolved.via_diameter,
        resolved.via_drill,
        PlanInput {
            board_path: Path::new("synthetic.kicad_pcb"),
            size_from_argument: (false, false),
            board_from: board_source::FROM_SAVED_BOARD,
            evidence: json!({}),
        },
    )
}

fn only_via(body: &Value) -> P {
    assert_eq!(body["island_count"], 1, "{body:#}");
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "via", "{body:#}");
    point(&proposal["via"]["position"])
}

#[test]
fn overlapping_fills_on_one_layer_are_one_piece() {
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND"],
    );
    // A B.Cu pour joined to F.Cu by a via, and a second B.Cu pour that only
    // overlaps it.
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(5.0, 5.0, 25.0, 25.0)]));
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(20.0, 20.0, 30.0, 30.0)]));
    model.vias.push(Via::uniform(
        (6.0, 6.0),
        0.3,
        0.15,
        vec!["F.Cu".into(), "B.Cu".into()],
        Some("GND".into()),
    ));
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["main_group"]["piece_count"], 3, "{body:#}");
}

#[test]
fn the_via_sits_in_the_island_fill_not_its_bounding_box() {
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND"],
    );
    // A 1 mm frame whose centre is its hole.
    model.fills.push(fill(
        "B.Cu",
        "island",
        vec![rect(10.0, 10.0, 20.0, 20.0), rect(11.0, 11.0, 19.0, 19.0)],
    ));
    let at = only_via(&plan_gnd(&model, &default_rules()));
    let r = 0.3;
    assert!(
        rect_dist(at, 11.0, 11.0, 19.0, 19.0) >= r - 1e-9,
        "{at:?} is over the frame's hole"
    );
    assert!(
        rect_dist(at, 10.0 + r, 10.0 + r, 20.0 - r, 20.0 - r) == 0.0,
        "{at:?} leaves the frame"
    );
}

#[test]
fn the_via_lands_in_main_fill_on_the_other_layer() {
    // Main F.Cu fill with a cut-out under the island's centre.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0), rect(12.0, 12.0, 18.0, 18.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.0, 10.0, 20.0, 20.0)]));
    let at = only_via(&plan_gnd(&model, &default_rules()));
    assert!(
        rect_dist(at, 12.0, 12.0, 18.0, 18.0) >= 0.3 - 1e-9,
        "{at:?} is over the F.Cu cut-out"
    );
}

#[test]
fn a_via_keeps_hole_clearance_and_hole_to_hole_from_a_bare_hole() {
    // A 1 mm unplated hole, no copper, at the island's centre.
    let hole = (15.0, 15.0);
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.0, 10.0, 20.0, 20.0)]));
    let mut mounting = pad("H1", None, hole, rounded_rect(1.0, 1.0, 0.5), &[]);
    mounting.hole_r = Some(0.5);
    model.pads.push(mounting);
    let (via_r, drill_r, hole_r) = (0.3, 0.15, 0.5);

    // KiCad's defaults: the via's copper to the hole (0.25) binds.
    let at = only_via(&plan_gnd(&model, &default_rules()));
    assert!(
        dist(at, hole) >= via_r + hole_r + DEFAULT_HOLE_CLEARANCE - 1e-9,
        "{at:?} breaks hole clearance"
    );

    // A 0.5 mm hole-to-hole minimum: drill to drill now binds.
    let rules = Rules {
        hole_to_hole: 0.5,
        ..default_rules()
    };
    let at = only_via(&plan_gnd(&model, &rules));
    assert!(
        dist(at, hole) >= drill_r + hole_r + 0.5 - 1e-9,
        "{at:?} breaks hole to hole"
    );
}

#[test]
fn a_via_keeps_the_other_nets_larger_class_clearance() {
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND", "SIG"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.0, 10.0, 20.0, 20.0)]));
    model.tracks.push(Track {
        a: (12.0, 15.0),
        b: (18.0, 15.0),
        half_width: 0.1,
        sag: 0.0,
        layer: "B.Cu".into(),
        net: Some("SIG".into()),
    });
    let mut rules = default_rules();
    rules.classes.push(NetClass {
        name: "Wide".into(),
        priority: 0,
        clearance: Some(0.5),
        track_width: None,
        via_diameter: None,
        via_drill: None,
    });
    rules.assignments.insert("SIG".into(), vec!["Wide".into()]);
    let at = only_via(&plan_gnd(&model, &rules));
    assert!(
        point_segment_distance(at, (12.0, 15.0), (18.0, 15.0)) - 0.1 >= 0.3 + 0.5 - 1e-9,
        "{at:?} is inside SIG's 0.5 mm class clearance"
    );
}

#[test]
fn the_track_to_a_pad_via_goes_around_other_nets_copper() {
    // Main F.Cu fill only from x = 11.5, so no via fits over the island, and a
    // short SIG track on B.Cu between U1's GND pad and the nearest via site.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(11.5, 0.0, 30.0, 20.0)],
        &["GND", "SIG"],
    );
    let pad_at = (10.0, 10.0);
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(9.75, 9.75, 10.25, 10.25)]));
    model.pads.push(pad(
        "U1",
        Some("GND"),
        pad_at,
        rounded_rect(0.4, 0.4, 0.0),
        &["B.Cu"],
    ));
    let wall = ((11.0, 9.5), (11.0, 10.5));
    model.tracks.push(Track {
        a: wall.0,
        b: wall.1,
        half_width: 0.1,
        sag: 0.0,
        layer: "B.Cu".into(),
        net: Some("SIG".into()),
    });
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["island_count"], 1, "{body:#}");
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    let (start, end) = (
        point(&proposal["track"]["start"]),
        point(&proposal["track"]["end"]),
    );
    assert_eq!(start, pad_at);
    assert!(
        seg_seg_dist(start, end, wall.0, wall.1) >= 0.1 + 0.1 + DEFAULT_CLEARANCE - 1e-9,
        "the track {start:?} -> {end:?} crosses the SIG track"
    );
}

#[test]
fn a_second_proposed_via_keeps_clear_of_the_first() {
    // Two islands stacked on In1.Cu and B.Cu: each one's best site is the
    // same point.
    let mut model = board(
        &["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("In1.Cu", "island", vec![rect(10.0, 10.0, 14.0, 14.0)]));
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.0, 10.0, 14.0, 14.0)]));
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["island_count"], 2, "{body:#}");
    let vias: Vec<P> = body["plan"]["vias"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| point(&v["position"]))
        .collect();
    assert_eq!(vias.len(), 2, "{body:#}");
    assert!(
        dist(vias[0], vias[1]) >= 0.15 + 0.15 + DEFAULT_HOLE_TO_HOLE - 1e-9,
        "{vias:?} break hole to hole"
    );
}

#[test]
fn a_fallback_track_keeps_hole_clearance_from_a_foreign_via() {
    // As the track test, with a 0.05 mm Default clearance and a SIG via
    // (0.6 / 0.4) 0.5 mm above the straight track to the nearest site: the
    // track would clear the via's copper (0.1 + 0.3 + 0.05) and not its
    // drill (0.1 + 0.2 + 0.25).
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(11.5, 0.0, 30.0, 20.0)],
        &["GND", "SIG"],
    );
    let pad_at = (10.0, 10.0);
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(9.75, 9.75, 10.25, 10.25)]));
    model.pads.push(pad(
        "U1",
        Some("GND"),
        pad_at,
        rounded_rect(0.4, 0.4, 0.0),
        &["B.Cu"],
    ));
    let foreign = (11.0, 10.5);
    model.vias.push(Via::uniform(
        foreign,
        0.3,
        0.2,
        vec!["F.Cu".into(), "B.Cu".into()],
        Some("SIG".into()),
    ));
    let mut rules = default_rules();
    rules.classes.push(NetClass {
        name: "Default".into(),
        priority: i64::from(i32::MAX),
        clearance: Some(0.05),
        track_width: None,
        via_diameter: None,
        via_drill: None,
    });
    let body = plan_gnd(&model, &rules);
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    let (start, end) = (
        point(&proposal["track"]["start"]),
        point(&proposal["track"]["end"]),
    );
    assert!(
        point_segment_distance(foreign, start, end) >= 0.1 + 0.2 + DEFAULT_HOLE_CLEARANCE - 1e-9,
        "the track {start:?} -> {end:?} passes within hole clearance of the via's drill"
    );
}

#[test]
fn a_through_hole_pad_anchors_a_fallback_track() {
    // A GND through-hole pad whose B.Cu island is too small for a via, and
    // main F.Cu fill only from x = 11.5, clear of the pad's F.Cu land.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(11.5, 0.0, 30.0, 20.0)],
        &["GND"],
    );
    let pad_at = (10.0, 10.0);
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(9.5, 9.5, 10.5, 10.5)]));
    let mut pth = pad(
        "J1",
        Some("GND"),
        pad_at,
        rounded_rect(0.8, 0.8, 0.4),
        &["F.Cu", "B.Cu"],
    );
    pth.hole_r = Some(0.2);
    model.pads.push(pth);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["island_count"], 1, "{body:#}");
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    assert_eq!(proposal["track"]["layer"], "B.Cu");
    assert_eq!(point(&proposal["track"]["start"]), pad_at);
}

#[test]
fn a_narrow_overlap_between_grid_sites_still_gets_a_via() {
    // A 2 x 2 mm B.Cu island and main F.Cu fill only 0.62 mm wide over it:
    // a 0.6 mm via fits with its centre between x = 10.64 and 10.66, between
    // the grid's 10.6 and 10.7.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(10.34, 0.0, 10.96, 40.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.0, 10.0, 12.0, 12.0)]));
    let at = only_via(&plan_gnd(&model, &default_rules()));
    assert!(
        (10.64 - 1e-9..=10.66 + 1e-9).contains(&at.0),
        "{at:?} is not over the narrow main fill"
    );
}

#[test]
fn the_track_starts_on_the_pad_centre_to_the_nanometre() {
    // The track test's board with the pad 0.4 µm off the micron grid: the
    // track starts where the pad is, not 0.4 µm away.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(11.5, 0.0, 30.0, 20.0)],
        &["GND"],
    );
    let pad_at = (10.0004, 10.0);
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(9.75, 9.75, 10.25, 10.25)]));
    model.pads.push(pad(
        "U1",
        Some("GND"),
        pad_at,
        rounded_rect(0.4, 0.4, 0.0),
        &["B.Cu"],
    ));
    let body = plan_gnd(&model, &default_rules());
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    assert_eq!(point(&proposal["track"]["start"]), pad_at);
    assert_eq!(
        body["plan"]["tracks"][0]["start"],
        proposal["track"]["start"]
    );
}

#[test]
fn round_pads_a_few_microns_apart_do_not_touch() {
    // Two 2 mm round GND pads 2.001 mm apart, along 2.5°, where the outline
    // drawn outside each circle (18 sides a quarter, within 1 µm) puts a
    // vertex 0.95 µm out: those outlines overlap. The copper is 1 µm apart,
    // and the outlines drawn inside are 2.9 µm apart there. Each touches a
    // different F.Cu fill.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 10.5, 20.0)],
        &["GND"],
    );
    let a = (10.0, 10.0);
    let angle = 2.5_f64.to_radians();
    let b = (a.0 + 2.001 * angle.cos(), a.1 + 2.001 * angle.sin());
    model
        .fills
        .push(fill("F.Cu", "island", vec![rect(12.5, 0.0, 20.0, 20.0)]));
    let round = Land {
        shape: PadShape::Circle,
        size: (2.0, 2.0),
        offset: (0.0, 0.0),
    };
    for (reference, center) in [("A", a), ("B", b)] {
        let base = pad(
            reference,
            Some("GND"),
            center,
            rect(0.0, 0.0, 0.0, 0.0),
            &["F.Cu"],
        );
        model.push_pad(base, 0.0, &[round], &[], |_| 0);
    }
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "islands_found", "{body:#}");
    assert_eq!(body["islands"][0]["pads"], json!(["B.1"]), "{body:#}");
}

#[test]
fn the_back_land_not_the_front_decides_what_the_pad_touches() {
    // A GND through-hole pad: a 2 mm square on F.Cu, where main fill holds
    // it, and a 1 mm square on B.Cu. A B.Cu fill from x = 10.7 reaches the
    // front land's 2 mm, not the back land's 1 mm.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 40.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.7, 8.0, 14.0, 12.0)]));
    let lands = [
        Land {
            shape: PadShape::Rect,
            size: (2.0, 2.0),
            offset: (0.0, 0.0),
        },
        Land {
            shape: PadShape::Rect,
            size: (1.0, 1.0),
            offset: (0.0, 0.0),
        },
    ];
    let mut base = pad(
        "J1",
        Some("GND"),
        (10.0, 10.0),
        rect(0.0, 0.0, 0.0, 0.0),
        &["F.Cu", "B.Cu"],
    );
    base.hole_r = Some(0.3);
    let pushed = model.push_pad(base, 0.0, &lands, &[], |l| usize::from(l == "B.Cu"));
    assert_eq!(pushed.len(), 2);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "islands_found", "{body:#}");
    assert_eq!(body["island_count"], 1, "{body:#}");
    // The pad is one pad in the main group, its two entries one conductor.
    assert_eq!(body["main_group"]["pad_count"], 1, "{body:#}");

    // A B.Cu fill that does reach the back land is joined to main fill
    // through the pad's hole: one conductor.
    model.fills[1] = fill("B.Cu", "island", vec![rect(10.4, 8.0, 14.0, 12.0)]);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "connected", "{body:#}");
}

#[test]
fn a_saved_pad_stack_has_a_land_per_layer() {
    // KiCad's own front/inner/back pad: J1 pad 1 at (100, 50), a 1.7 mm
    // square on F.Cu and a 2 mm circle on B.Cu
    // (`specctra_padstack_modes.README.md`).
    let content = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"
    );
    let model = saved_model(content, "GND").unwrap();
    let entries: Vec<&Pad> = model
        .pads
        .iter()
        .filter(|p| p.number == "1" && dist(p.center, (100.0, 50.0)) < 1e-9)
        .collect();
    assert_eq!(entries.len(), 2, "{entries:#?}");
    assert!(entries[0].stack.is_some() && entries[0].stack == entries[1].stack);
    let width = |p: &Pad| p.bbox.max_x - p.bbox.min_x;
    let front = entries.iter().find(|p| p.on("F.Cu")).unwrap();
    let back = entries.iter().find(|p| p.on("B.Cu")).unwrap();
    assert!((width(front) - 1.7).abs() < 1e-9, "{front:#?}");
    // The circle drawn outside it spans its 2 mm diameter.
    assert!((width(back) - 2.0).abs() < 1e-6, "{back:#?}");
}

/// KiCad's IPC message for a footprint it placed, from `tests/fixtures`.
fn captured_footprint(bytes: &[u8]) -> prost_types::Any {
    prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".into(),
        value: bytes.to_vec(),
    }
}

fn four_layer_model() -> Model {
    Model {
        copper: ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
            .iter()
            .map(|l| l.to_string())
            .collect(),
        ..Default::default()
    }
}

#[test]
fn a_live_pad_stack_has_a_land_per_layer() {
    // J1 at (100, 100), F.Cu, 0°: pad 1 is a 1.7 mm square on F.Cu, a 1.2 mm
    // circle inside and a 1.5 mm rounded square offset (0, 0.2) on B.Cu
    // (`padstacks_ipc.README.md`).
    let mut model = four_layer_model();
    let mut custom = Vec::new();
    live_item(
        &mut model,
        &captured_footprint(include_bytes!(
            "../../../copperpour-core/tests/fixtures/padstacks_front_0_ipc.bin"
        )),
        "GND",
        FootprintZoneFrame::Board,
        &mut custom,
    );
    assert!(model.skipped.is_empty(), "{:?}", model.skipped);
    let entries: Vec<&Pad> = model.pads.iter().filter(|p| p.number == "1").collect();
    assert_eq!(entries.len(), 3, "{entries:#?}");
    let on = |layer: &str| *entries.iter().find(|p| p.on(layer)).unwrap();
    let width = |p: &Pad| p.bbox.max_x - p.bbox.min_x;
    let middle_y = |p: &Pad| (p.bbox.min_y + p.bbox.max_y) / 2.0;
    assert!((width(on("F.Cu")) - 1.7).abs() < 1e-6);
    let inner = on("In1.Cu");
    assert!(inner.on("In2.Cu"), "every inner layer has the inner land");
    assert!((width(inner) - 1.2).abs() < 1e-6, "{inner:#?}");
    let back = on("B.Cu");
    assert!(width(back) > 1.5 - 1e-6 && width(back) < 1.52, "{back:#?}");
    assert!((middle_y(back) - 100.2).abs() < 1e-6, "{back:#?}");
}

#[test]
fn a_footprint_rule_area_is_read_from_kicads_live_footprint() {
    // MK1 at (100, 100), F.Cu, 0°: the layer marker's rule area keeps
    // tracks and vias out of -1.27..2.54 x -2.54..0 on every copper layer
    // (`rule_areas_ipc.README.md`).
    let mut model = four_layer_model();
    live_item(
        &mut model,
        &captured_footprint(include_bytes!(
            "../../../copperpour-core/tests/fixtures/rule_areas_layer_marker_front_0_ipc.bin"
        )),
        "GND",
        FootprintZoneFrame::Board,
        &mut Vec::new(),
    );
    assert_eq!(model.keepouts.len(), 1, "{:?}", model.keepouts);
    let keepout = &model.keepouts[0];
    assert!(keepout.vias && keepout.tracks);
    assert_eq!(keepout.layers, model.copper);
    let b = keepout.bbox;
    for (got, want) in [
        (b.min_x, 98.73),
        (b.max_x, 102.54),
        (b.min_y, 97.46),
        (b.max_y, 100.0),
    ] {
        assert!((got - want).abs() < 1e-6, "{b:?}");
    }
}

/// #1680: KiCad 11 sends the outline in the footprint's frame; it is read
/// where KiCad 10.0.9 wrote the same rule area on the board, at 120/140 mm
/// turned 30° (`rule_areas_ipc.README.md`).
#[test]
fn a_kicad_11_footprint_rule_area_is_read_on_the_board() {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types::BoardLayer;
    use kiapi::common::commands;
    let (_dir, board) = board_in_temp_dir();
    let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(
        &board,
        |command| match command.type_url.rsplit('.').next()? {
            "GetVersion" => Some(pack_any(
                &commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major: 11,
                        ..Default::default()
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            )),
            "GetBoardEnabledLayers" => Some(pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: 2,
                    layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            )),
            "GetItems" => Some(pack_any(
                &commands::GetItemsResponse {
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![captured_footprint(include_bytes!(
                        "../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_30_kicad11_ipc.bin"
                    ))],
                    ..Default::default()
                },
                "kiapi.common.commands.GetItemsResponse",
            )),
            _ => None,
        },
    );
    let client = KiCadIpcClient::new(server.address());
    let document = client.find_open_board(&board).unwrap();
    let model = live_model(&client, document, "GND").unwrap();
    let [keepout] = model.keepouts.as_slice() else {
        panic!("one rule area: {:?}", model.keepouts);
    };
    for (got, want) in keepout.ring.iter().zip([
        (119.220096, 138.949167),
        (119.479904, 138.799167),
        (119.829904, 139.405385),
        (120.566025, 138.980385),
    ]) {
        assert!(
            (got.0 - want.0).abs() < 2e-6 && (got.1 - want.1).abs() < 2e-6,
            "{got:?} is not {want:?}"
        );
    }
}

#[tokio::test]
async fn a_footprint_rule_area_keeps_the_via_out() {
    // Without MK1 the U1 island's via sits inside where its rule area is.
    let area = (122.46, 58.06, 126.27, 60.6);
    let inside = |at: P| rect_dist(at, area.0, area.1, area.2, area.3) < 0.3;
    let (_dir, board) = board_in_temp_dir();
    let (_, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    let at = point(&island_holding(&body, "U1.1")["proposal"]["via"]["position"]);
    assert!(inside(at), "{at:?}: the test needs the via under the area");

    std::fs::write(
        &board,
        include_str!("../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb"),
    )
    .unwrap();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    let proposal = &island_holding(&body, "U1.1")["proposal"];
    assert_eq!(proposal["kind"], "via", "{proposal:#}");
    let at = point(&proposal["via"]["position"]);
    assert!(!inside(at), "{at:?} inside MK1's rule area");
    assert!(
        !body["not_checked"].to_string().contains("footprint"),
        "{body:#}"
    );
}

#[test]
fn an_item_that_does_not_decode_is_skipped_not_fatal() {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types as board;
    let garbage = |name: &str| prost_types::Any {
        type_url: format!("type.googleapis.com/{name}"),
        value: vec![0xff; 8],
    };
    let mut model = Model {
        copper: vec!["F.Cu".into(), "B.Cu".into()],
        ..Default::default()
    };
    let mut custom = Vec::new();
    for name in [
        "kiapi.board.types.Track",
        "kiapi.board.types.Arc",
        "kiapi.board.types.Via",
        "kiapi.board.types.Zone",
        "kiapi.board.types.FootprintInstance",
    ] {
        live_item(
            &mut model,
            &garbage(name),
            "GND",
            FootprintZoneFrame::Board,
            &mut custom,
        );
    }
    // A footprint that decodes, holding a pad that does not.
    let footprint = board::FootprintInstance {
        definition: Some(board::Footprint {
            items: vec![garbage("kiapi.board.types.Pad")],
            ..Default::default()
        }),
        ..Default::default()
    };
    live_item(
        &mut model,
        &pack_any(&footprint, "kiapi.board.types.FootprintInstance"),
        "GND",
        FootprintZoneFrame::Board,
        &mut custom,
    );
    assert_eq!(
        model.skipped,
        BTreeMap::from([
            ("arc", 1),
            ("footprint", 1),
            ("pad", 1),
            ("track", 1),
            ("via", 1),
            ("zone", 1),
        ])
    );
    // What did read still answers, partly.
    model
        .fills
        .push(fill("F.Cu", "gnd", vec![rect(0.0, 0.0, 10.0, 10.0)]));
    model.net_zones.push("gnd".into());
    model.nets.insert("GND".into());
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(
        body["coverage"],
        json!({ "status": "partial", "gaps": ["skipped_items"] })
    );
}

#[test]
fn a_live_zone_of_unknown_kind_is_skipped_and_a_graphical_one_ignored() {
    use kiapi::board::types as board;
    let mut model = Model {
        copper: vec!["F.Cu".into(), "B.Cu".into()],
        ..Default::default()
    };
    let unknown = board::Zone {
        r#type: board::ZoneType::ZtUnknown as i32,
        ..Default::default()
    };
    let copper_without_settings = board::Zone {
        r#type: board::ZoneType::ZtCopper as i32,
        ..Default::default()
    };
    let graphical = board::Zone {
        r#type: board::ZoneType::ZtGraphical as i32,
        ..Default::default()
    };
    for zone in [&unknown, &copper_without_settings, &graphical] {
        live_zone(&mut model, zone, "GND");
    }
    assert_eq!(model.skipped, BTreeMap::from([("zone", 2)]));
}

#[test]
fn a_custom_pads_arc_primitive_bulges_past_its_three_points() {
    // A semicircle of radius 1 through 315°, 225° and 135° (y down): it
    // reaches x = -1 and y = -1 between its points, which reach only 0.707.
    let pad = parse_sexp(
        "(pad \"1\" smd custom (at 0 0) (size 0.2 0.2) (layers \"F.Cu\")
           (primitives (gr_arc (start 0.707107 -0.707107) (mid -0.707107 -0.707107)
                               (end -0.707107 0.707107) (width 0.1))))",
    )
    .unwrap();
    let (_, (w, h)) = custom_pad_extent(&pad, (0.2, 0.2));
    for half in [w / 2.0, h / 2.0] {
        assert!(
            (1.05 - 1e-6..=1.05 + 2.0 * ARC_TOLERANCE_MM).contains(&half),
            "half extent {half}"
        );
    }
}

/// KiCad 11's ellipse primitives have a centre and radii, no points on them.
#[test]
fn a_custom_pads_ellipse_primitives_reach_their_extremes() {
    let half = |primitive: &str| {
        let pad = parse_sexp(&format!(
            "(pad \"1\" smd custom (at 0 0) (size 0.2 0.2) (layers \"F.Cu\") (primitives {primitive}))"
        ))
        .unwrap();
        let (_, (w, h)) = custom_pad_extent(&pad, (0.2, 0.2));
        (w / 2.0, h / 2.0)
    };
    let near = |got: (f64, f64), want: (f64, f64)| {
        assert!(
            (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
            "{got:?}, not {want:?}"
        );
    };
    // Turned 90°, the 2 mm radius lies along y.
    let whole = "(gr_ellipse (center 0.5 0) (major_radius 2) (minor_radius 1) (rotation_angle 90) (width 0.1))";
    near(half(whole), (1.55, 2.05));
    // Its half from 90° to 270° is the left one.
    let left = "(gr_ellipse_arc (center 0 0) (major_radius 2) (minor_radius 1) (rotation_angle 0) (start_angle 90) (end_angle 270) (width 0.1))";
    near(half(left), (2.05, 1.05));
}

#[test]
fn clearance_to_an_arc_track_is_measured_from_the_arc() {
    // A 0.25 mm SIG arc track on In1.Cu, a semicircle of radius 20 about
    // (50, 50). A 0.6 / 0.3 via keeps 0.3 + 0.2 + 0.125 = 0.625 mm from the
    // arc's centre line; a 0.2 mm GND track 0.1 + 0.2 + 0.125 = 0.425 mm.
    let mut model = board(
        &["F.Cu", "In1.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 100.0, 100.0)],
        &["GND", "SIG"],
    );
    let (c, r) = ((50.0, 50.0), 20.0);
    model.tracks = arc_tracks(
        (c.0 + r, c.1),
        (c.0, c.1 - r),
        (c.0 - r, c.1),
        0.25,
        "In1.Cu",
        Some("SIG".into()),
    );
    model.pads.push(pad(
        "U9",
        Some("GND"),
        (0.0, 0.0),
        rect(-0.1, -0.1, 0.1, 0.1),
        &["In1.Cu"],
    ));
    let rules = default_rules();
    let resolved = rules.resolve(Some("GND"));
    let planner = Planner::new(&model, "GND", &rules, &resolved, (0.6, 0.3), Vec::new());
    let near = planner.near(BBox::of([c]).unwrap().inflate(r + 2.0));
    let at = |radius: f64, angle: f64| (c.0 + radius * angle.cos(), c.1 + radius * angle.sin());

    // The arc is read, as chords, and is there at its midpoint, whatever
    // chords it was cut into.
    assert!(model.tracks.len() > 1, "{} chords", model.tracks.len());
    assert!(!planner.via_site_clear((c.0, c.1 - r), &near));

    // Where a chord is furthest inside the arc, just under each minimum
    // from the arc is still too near, whatever the chords say.
    for t in &model.tracks {
        let mid = ((t.a.0 + t.b.0) / 2.0 - c.0, (t.a.1 + t.b.1) / 2.0 - c.1);
        let angle = mid.1.atan2(mid.0);
        let q = at(r + 0.625 - t.sag / 2.0, angle);
        assert!(!planner.via_site_clear(q, &near), "via at {q:?}");
        let q = at(r + 0.425 - t.sag / 2.0, angle);
        assert!(
            !planner.track_clear(q, q, "In1.Cu", 0, &near),
            "track at {q:?}"
        );
    }
    // And a little over the minimum is clear all along it.
    for k in 0..=1000 {
        let angle = -std::f64::consts::PI * k as f64 / 1000.0;
        let q = at(r + 0.65, angle);
        assert!(planner.via_site_clear(q, &near), "via at {q:?}");
    }

    // A rule area drawn as a circle of radius 2 is chords inside the circle:
    // just under a via's radius (or a track's half width) from the true
    // circle, where a chord is furthest in, is still inside the keep-out.
    let (k, kr) = ((10.0, 10.0), 2.0);
    let (ring, sag) = arc_chords((k.0 + kr, k.1), (k.0, k.1 - kr), (k.0 - kr, k.1));
    let (lower, _) = arc_chords((k.0 - kr, k.1), (k.0, k.1 + kr), (k.0 + kr, k.1));
    let ring: Vec<P> = ring.into_iter().chain(lower).collect();
    model.tracks.clear();
    model.keepouts = vec![Keepout {
        layers: model.copper.clone(),
        bbox: BBox::of(ring.iter().copied()).unwrap(),
        ring: ring.clone(),
        vias: true,
        tracks: true,
    }];
    let planner = Planner::new(&model, "GND", &rules, &resolved, (0.6, 0.3), Vec::new());
    let near = planner.near(BBox::of([k]).unwrap().inflate(kr + 2.0));
    let (a, b) = (ring[0], ring[1]);
    let angle = ((a.1 + b.1) / 2.0 - k.1).atan2((a.0 + b.0) / 2.0 - k.0);
    let q = (
        k.0 + (kr + 0.3 - sag / 2.0) * angle.cos(),
        k.1 + (kr + 0.3 - sag / 2.0) * angle.sin(),
    );
    assert!(!planner.via_site_clear(q, &near), "via at {q:?}");
    let q = (
        k.0 + (kr + 0.1 - sag / 2.0) * angle.cos(),
        k.1 + (kr + 0.1 - sag / 2.0) * angle.sin(),
    );
    assert!(
        !planner.track_clear(q, q, "In1.Cu", 0, &near),
        "track at {q:?}"
    );
}

// ─── Second review round ─────────────────────────────────────────────────────

/// A planner for GND on `model` with `rules` and a `(diameter, drill)` via,
/// main fill the model's first fill.
fn planner_for<'a>(model: &'a Model, rules: &'a Rules, via: (f64, f64)) -> Planner<'a> {
    let resolved = rules.resolve(Some("GND"));
    Planner::new(model, "GND", rules, &resolved, via, vec![&model.fills[0]])
}

/// Whether a via at `p` keeps every clearance `planner` checks.
fn site_clear(planner: &Planner<'_>, p: P) -> bool {
    planner.via_site_clear(p, &planner.near(BBox::of([p]).unwrap().inflate(3.0)))
}

fn class_clearance(rules: &mut Rules, clearance: f64) {
    rules.classes.push(NetClass {
        name: "Default".into(),
        priority: i64::from(i32::MAX),
        clearance: Some(clearance),
        track_width: None,
        via_diameter: None,
        via_drill: None,
    });
}

#[test]
fn a_round_pad_touches_fill_it_overlaps_by_ten_microns() {
    // A 2 mm through-hole pad in main F.Cu fill, and a B.Cu fill whose
    // straight edge is 0.99 mm from its centre, square to the direction
    // halfway between two vertices of a 16-sided outline drawn inside it
    // (11.25°). The pad reaches 1.0 mm that way: they overlap by 10 µm. A
    // 16-gon drawn inside would reach 0.981 mm and miss.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND"],
    );
    let c = (10.0, 10.0);
    let t = 11.25_f64.to_radians();
    let (u, v) = ((t.cos(), t.sin()), (-t.sin(), t.cos()));
    let at = |along: f64, across: f64| {
        (
            c.0 + along * u.0 + across * v.0,
            c.1 + along * u.1 + across * v.1,
        )
    };
    model.fills.push(fill(
        "B.Cu",
        "island",
        vec![vec![
            at(0.99, -3.0),
            at(5.0, -3.0),
            at(5.0, 3.0),
            at(0.99, 3.0),
        ]],
    ));
    let round = Land {
        shape: PadShape::Circle,
        size: (2.0, 2.0),
        offset: (0.0, 0.0),
    };
    let mut base = pad(
        "J1",
        Some("GND"),
        c,
        rect(0.0, 0.0, 0.0, 0.0),
        &["F.Cu", "B.Cu"],
    );
    base.hole_r = Some(0.5);
    model.push_pad(base, 0.0, &[round], &[], |_| 0);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["coverage"]["status"], "complete", "{body:#}");
}

#[test]
fn custom_lands_of_one_pad_stay_separate_until_kicad_outlines_them() {
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let nm = |v: f64| (v * 1e6).round() as i64;
    let vec2 = |x: f64, y: f64| common::Vector2 {
        x_nm: nm(x),
        y_nm: nm(y),
    };
    // Two custom lands with the same 0.5 mm anchor: KiCad's outline of the
    // F.Cu one is 3 mm across, of the B.Cu one 1 mm.
    let land = |layer: board::BoardLayer| board::PadStackLayer {
        layer: layer as i32,
        shape: board::PadStackShape::PssCustom as i32,
        size: Some(vec2(0.5, 0.5)),
        ..Default::default()
    };
    let pad = board::Pad {
        id: Some(common::Kiid {
            value: "pad-1".into(),
        }),
        number: "1".into(),
        position: Some(vec2(10.0, 10.0)),
        r#type: board::PadType::PtSmd as i32,
        net: Some(board::Net {
            name: "GND".into(),
            ..Default::default()
        }),
        pad_stack: Some(board::PadStack {
            r#type: board::PadStackType::PstCustom as i32,
            layers: vec![
                board::BoardLayer::BlFCu as i32,
                board::BoardLayer::BlBCu as i32,
            ],
            copper_layers: vec![
                land(board::BoardLayer::BlFCu),
                land(board::BoardLayer::BlBCu),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND"],
    );
    let customs = live_pad(&mut model, "U1", &pad).unwrap();
    assert_eq!(customs.len(), 2, "{customs:?}");
    assert_ne!(customs[0].0, customs[1].0);
    let square = |half: f64| common::PolygonWithHoles {
        outline: Some(common::PolyLine {
            nodes: [(-half, -half), (half, -half), (half, half), (-half, half)]
                .into_iter()
                .map(|(x, y)| common::PolyLineNode {
                    geometry: Some(common::poly_line_node::Geometry::Point(vec2(
                        10.0 + x,
                        10.0 + y,
                    ))),
                })
                .collect(),
            closed: true,
        }),
        holes: Vec::new(),
    };
    for (index, id, layer) in customs.clone() {
        let half = if layer == board::BoardLayer::BlFCu {
            1.5
        } else {
            0.5
        };
        let outlines = HashMap::from([(id.clone(), square(half))]);
        apply_custom_outlines(&mut model, vec![(index, id)], &outlines);
    }
    // Each land is now KiCad's outline for its own layer, not the anchor.
    for (index, _, layer) in &customs {
        let b = &model.pads[*index].bbox;
        let want = if *layer == board::BoardLayer::BlFCu {
            3.0
        } else {
            1.0
        };
        for side in [b.max_x - b.min_x, b.max_y - b.min_y] {
            assert!((side - want).abs() < 1e-9, "{layer:?}: {b:?}");
        }
    }
    // A B.Cu fill the F.Cu outline would reach (x from 11.2) but the B.Cu
    // one (to 10.5) does not: it is cut off.
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(11.2, 5.0, 15.0, 15.0)]));
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["island_count"], 1, "{body:#}");
    assert_eq!(body["islands"][0]["layers"], json!(["B.Cu"]), "{body:#}");
}

#[test]
fn a_via_has_its_own_diameter_on_each_layer() {
    // KiCad-saved: 0.6 mm on F.Cu and inner layers, 1 mm on B.Cu.
    let text = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_locked_via.kicad_pcb"
    );
    let model = saved_model(text, "GND").unwrap();
    let via = model
        .vias
        .iter()
        .find(|v| v.at == (105.0, 50.0))
        .expect("the locked via");
    assert_eq!(via.r_on("F.Cu"), Some(0.3), "{via:?}");
    assert_eq!(via.r_on("B.Cu"), Some(0.5), "{via:?}");
    assert_eq!(via.r_max(), 0.5);

    // Live, front/inner/back: In1_Cu stands for every inner layer.
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let vec2 = |d: f64| common::Vector2 {
        x_nm: (d * 1e6).round() as i64,
        y_nm: (d * 1e6).round() as i64,
    };
    let entry = |layer: board::BoardLayer, d: f64| board::PadStackLayer {
        layer: layer as i32,
        size: Some(vec2(d)),
        ..Default::default()
    };
    let live = board::Via {
        position: Some(vec2(5.0)),
        pad_stack: Some(board::PadStack {
            r#type: board::PadStackType::PstFrontInnerBack as i32,
            drill: Some(board::DrillProperties {
                start_layer: board::BoardLayer::BlFCu as i32,
                end_layer: board::BoardLayer::BlBCu as i32,
                diameter: Some(vec2(0.3)),
                ..Default::default()
            }),
            copper_layers: vec![
                entry(board::BoardLayer::BlFCu, 0.6),
                entry(board::BoardLayer::BlIn1Cu, 0.8),
                entry(board::BoardLayer::BlBCu, 1.0),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let copper: Vec<String> = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
        .iter()
        .map(|l| l.to_string())
        .collect();
    let via = live_via(&copper, &live).unwrap();
    assert_eq!(via.radii, vec![0.3, 0.4, 0.4, 0.5], "{via:?}");
}

#[test]
fn a_stitching_via_keeps_clear_of_a_foreign_vias_widest_layer() {
    // A SIG via 0.6 mm on F.Cu and 1 mm on B.Cu. A new 0.6 / 0.3 via must
    // be 0.3 + 0.5 + 0.2 = 1.0 mm away on B.Cu; 0.8 would do on F.Cu. At
    // 0.95 only the B.Cu copper rule refuses it (its hole to that copper
    // needs 0.15 + 0.5 + 0.25 = 0.9).
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND", "SIG"],
    );
    let mut foreign = Via::uniform(
        (10.0, 10.0),
        0.3,
        0.15,
        vec!["F.Cu".into(), "B.Cu".into()],
        Some("SIG".into()),
    );
    foreign.radii = vec![0.3, 0.5];
    model.vias.push(foreign);
    let rules = default_rules();
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(!site_clear(&planner, (10.95, 10.0)));
    assert!(site_clear(&planner, (11.01, 10.0)));
}

#[test]
fn via_clearance_uses_the_size_apply_copper_writes() {
    // 0.6000006 mm is written as 600001 nm: radius 0.3000005, not
    // 0.3000003. A SIG track edge 0.5000004 mm away clears the second by the
    // 0.2 mm clearance, not the first.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND", "SIG"],
    );
    let track = |y: f64| Track {
        a: (5.0, y),
        b: (15.0, y),
        half_width: 0.05,
        sag: 0.0,
        layer: "F.Cu".into(),
        net: Some("SIG".into()),
    };
    model.tracks.push(track(10.0 + 0.05 + 0.5000004));
    let rules = default_rules();
    let planner = planner_for(&model, &rules, (0.6000006, 0.3));
    assert_eq!(planner.via_r, 0.3000005);
    assert!(!site_clear(&planner, (10.0, 10.0)));
    model.tracks[0] = track(10.0 + 0.05 + 0.5000006);
    let planner = planner_for(&model, &rules, (0.6000006, 0.3));
    assert!(site_clear(&planner, (10.0, 10.0)));
}

#[test]
fn a_proposed_drill_keeps_hole_clearance_from_foreign_copper() {
    // Copper clearance 0.05 mm, hole clearance 0.25. A new 0.6 / 0.3 via.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 40.0, 20.0)],
        &["GND", "SIG"],
    );
    // A 0.6 mm round SIG surface pad: at 0.67 mm its copper is 0.07 from
    // the new via's, but the new hole is 0.22 from its copper.
    model.pads.push(pad(
        "U1",
        Some("SIG"),
        (10.0, 10.0),
        rounded_rect(0.6, 0.6, 0.3),
        &["F.Cu"],
    ));
    // A SIG via 0.8 / 0.2: at 0.78 only the new hole to its copper refuses
    // (0.15 + 0.4 + 0.25 = 0.8).
    model.vias.push(Via::uniform(
        (20.0, 10.0),
        0.4,
        0.1,
        vec!["F.Cu".into(), "B.Cu".into()],
        Some("SIG".into()),
    ));
    // A SIG via 0.4 / 0.3: at 0.65 only the new copper to its hole refuses
    // (0.3 + 0.15 + 0.25 = 0.7).
    model.vias.push(Via::uniform(
        (30.0, 10.0),
        0.2,
        0.15,
        vec!["F.Cu".into(), "B.Cu".into()],
        Some("SIG".into()),
    ));
    let mut rules = default_rules();
    class_clearance(&mut rules, 0.05);
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(!site_clear(&planner, (10.67, 10.0)), "pad copper");
    assert!(site_clear(&planner, (10.71, 10.0)));
    assert!(!site_clear(&planner, (20.78, 10.0)), "via copper");
    assert!(site_clear(&planner, (20.81, 10.0)));
    assert!(!site_clear(&planner, (30.65, 10.0)), "via hole");
    assert!(site_clear(&planner, (30.71, 10.0)));
}

/// The board of `a_through_hole_pad_anchors_a_fallback_track`: a GND
/// through-hole pad at (10, 10) in a B.Cu island too small for a via, main
/// F.Cu fill from x = 11.5.
fn track_only_board() -> Model {
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(11.5, 0.0, 30.0, 20.0)],
        &["GND"],
    );
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(9.5, 9.5, 10.5, 10.5)]));
    let mut pth = pad(
        "J1",
        Some("GND"),
        (10.0, 10.0),
        rounded_rect(0.8, 0.8, 0.4),
        &["F.Cu", "B.Cu"],
    );
    pth.hole_r = Some(0.2);
    model.pads.push(pth);
    model
}

#[test]
fn a_fallback_track_is_at_least_the_board_minimum_width() {
    let model = track_only_board();
    let mut rules = default_rules();
    rules.min_track_width = 0.25;
    let body = plan_gnd(&model, &rules);
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    assert_eq!(proposal["track"]["width"], 0.25, "{body:#}");
    assert_eq!(body["plan"]["tracks"][0]["width"], 0.25, "{body:#}");
    assert_eq!(body["rules"]["track_width_mm"], 0.25, "{body:#}");
    // And the wider track is what keeps clear: a SIG track whose edge is
    // 0.31 mm from the straight path clears a 0.2 mm track by 0.2, not a
    // 0.25 mm one.
    let mut model = track_only_board();
    model.nets.insert("SIG".into());
    model.tracks.push(Track {
        a: (0.0, 10.0 + 0.125 + 0.31),
        b: (30.0, 10.0 + 0.125 + 0.31),
        half_width: 0.125,
        sag: 0.0,
        layer: "B.Cu".into(),
        net: Some("SIG".into()),
    });
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    let near = planner.near(BBox::of([(10.0, 10.0)]).unwrap().inflate(3.0));
    assert!(!planner.track_clear((10.0, 10.0), (12.5, 10.0), "B.Cu", 0, &near));
}

#[tokio::test]
async fn the_board_minimum_track_width_is_read_from_the_project() {
    let (_dir, board) = board_in_temp_dir();
    std::fs::write(
        board.with_extension("kicad_pro"),
        json!({ "board": { "design_settings": { "rules": {
            "min_track_width": 0.3, "min_copper_edge_clearance": 0.4
        } } } })
        .to_string(),
    )
    .unwrap();
    let (is_error, body) = served(json!({ "board": board, "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["rules"]["min_track_width_mm"], 0.3, "{body:#}");
    assert_eq!(body["rules"]["copper_edge_clearance_mm"], 0.4, "{body:#}");
    let tracks = body["plan"]["tracks"].as_array().unwrap();
    assert!(!tracks.is_empty(), "{body:#}");
    for track in tracks {
        assert_eq!(track["width"], 0.3, "{body:#}");
    }
}

#[test]
fn a_fallback_track_does_not_cross_a_board_cutout() {
    // A slot wall at x = 11 between the pad and all of main fill.
    let mut model = track_only_board();
    model.edges = chain_edges(&[(11.0, 0.0), (11.0, 20.0)], false, 0.0);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "unresolved",
        "{body:#}"
    );
    // Far from the track's path, the same slot does not stop it.
    model.edges = chain_edges(&[(25.0, 0.0), (25.0, 20.0)], false, 0.0);
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "track_and_via",
        "{body:#}"
    );
}

#[test]
fn the_board_edge_is_read_from_the_saved_board_and_its_footprints() {
    // The fixture's outline: a 100..150 x 50..80 rectangle.
    let model = saved_model(FIXTURE, "GND").unwrap();
    let bbox = BBox::of(model.edges.iter().flat_map(|e| [e.a, e.b])).unwrap();
    assert_eq!(
        (bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y),
        (100.0, 50.0, 150.0, 80.0)
    );
    // A footprint's slot, written in its own frame.
    let text = FIXTURE.replacen(
        "\t(gr_rect\n",
        "\t(footprint \"Slot\"\n\t\t(layer \"F.Cu\")\n\t\t(at 120 70)\n\t\t(fp_line\n\
         \t\t\t(start 0 -1)\n\t\t\t(end 0 1)\n\t\t\t(stroke (width 0.05) (type default))\n\
         \t\t\t(layer \"Edge.Cuts\")\n\t\t)\n\t)\n\t(gr_rect\n",
        1,
    );
    let model = saved_model(&text, "GND").unwrap();
    assert!(
        model
            .edges
            .iter()
            .any(|e| e.a == (120.0, 69.0) && e.b == (120.0, 71.0)),
        "{:?}",
        model.edges
    );
}

#[test]
fn the_board_edge_is_read_from_kicads_live_shapes() {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let vec2 = |x: f64, y: f64| common::Vector2 {
        x_nm: (x * 1e6).round() as i64,
        y_nm: (y * 1e6).round() as i64,
    };
    let segment = |layer: board::BoardLayer, a: P, b: P| board::BoardGraphicShape {
        shape: Some(common::GraphicShape {
            geometry: Some(common::graphic_shape::Geometry::Segment(
                common::GraphicSegmentAttributes {
                    start: Some(vec2(a.0, a.1)),
                    end: Some(vec2(b.0, b.1)),
                },
            )),
            ..Default::default()
        }),
        layer: layer as i32,
        ..Default::default()
    };
    let footprint = board::FootprintInstance {
        definition: Some(board::Footprint {
            items: vec![pack_any(
                &segment(board::BoardLayer::BlEdgeCuts, (5.0, 0.0), (5.0, 2.0)),
                "kiapi.board.types.BoardGraphicShape",
            )],
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND"],
    );
    let mut custom = Vec::new();
    for item in [
        pack_any(
            &segment(board::BoardLayer::BlEdgeCuts, (0.0, 0.0), (20.0, 0.0)),
            "kiapi.board.types.BoardGraphicShape",
        ),
        // Silkscreen is not the board's edge.
        pack_any(
            &segment(board::BoardLayer::BlFSilkS, (0.0, 1.0), (20.0, 1.0)),
            "kiapi.board.types.BoardGraphicShape",
        ),
        pack_any(&footprint, "kiapi.board.types.FootprintInstance"),
    ] {
        live_item(
            &mut model,
            &item,
            "GND",
            FootprintZoneFrame::Board,
            &mut custom,
        );
    }
    let ends: Vec<(P, P)> = model.edges.iter().map(|e| (e.a, e.b)).collect();
    assert_eq!(
        ends,
        vec![((0.0, 0.0), (20.0, 0.0)), ((5.0, 0.0), (5.0, 2.0))],
        "{model:?}"
    );
}

#[test]
fn the_fallback_track_starts_on_the_land_not_the_pad_position() {
    // A pad at (10, 10) whose B.Cu land is offset 1 mm right, to (11, 10),
    // where it touches a B.Cu island too small for a via. Main F.Cu fill is
    // left of the pad, clear of its F.Cu land.
    let mut model = board(&["F.Cu", "B.Cu"], vec![rect(0.0, 0.0, 9.4, 20.0)], &["GND"]);
    model
        .fills
        .push(fill("B.Cu", "island", vec![rect(10.9, 9.7, 11.6, 10.3)]));
    let round = |offset: P| Land {
        shape: PadShape::Circle,
        size: (0.4, 0.4),
        offset,
    };
    let base = pad(
        "U1",
        Some("GND"),
        (10.0, 10.0),
        rect(0.0, 0.0, 0.0, 0.0),
        &["F.Cu", "B.Cu"],
    );
    model.push_pad(
        base,
        0.0,
        &[round((0.0, 0.0)), round((1.0, 0.0))],
        &[],
        |l| usize::from(l == "B.Cu"),
    );
    let body = plan_gnd(&model, &default_rules());
    let proposal = &body["islands"][0]["proposal"];
    assert_eq!(proposal["kind"], "track_and_via", "{body:#}");
    assert_eq!(proposal["track"]["layer"], "B.Cu", "{body:#}");
    assert_eq!(point(&proposal["track"]["start"]), (11.0, 10.0), "{body:#}");
}

#[test]
fn a_fallback_track_never_starts_off_the_pads_copper() {
    // The board of the through-hole pad test, but the pad's copper is a
    // strip right of its position (as a custom pad's outline can be): the
    // island touches it, the pad position is not in it, and a track from
    // there would start in bare board.
    let mut model = track_only_board();
    let shifted = rect(0.2, -0.4, 0.6, 0.4)
        .into_iter()
        .map(|(x, y)| (10.0 + x, 10.0 + y))
        .collect::<Vec<P>>();
    let pad = &mut model.pads[0];
    pad.bbox = BBox::of(shifted.iter().copied()).unwrap();
    pad.contact = shifted.clone();
    pad.outline = shifted;
    pad.hole_r = None;
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["island_count"], 1, "{body:#}");
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "unresolved",
        "{body:#}"
    );
}

#[test]
fn grouping_is_skipped_when_the_net_has_no_fill() {
    let runs = || GROUPS_RUNS.with(|r| r.get());
    // GND pads and a zone, but no fill.
    let mut model = board(&["F.Cu", "B.Cu"], vec![rect(0.0, 0.0, 1.0, 1.0)], &["GND"]);
    model.fills.clear();
    for k in 0..3 {
        model.pads.push(pad(
            "U1",
            Some("GND"),
            (k as f64, 0.0),
            rect(-0.2, -0.2, 0.2, 0.2),
            &["F.Cu"],
        ));
    }
    let before = runs();
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "no_fill", "{body:#}");
    assert_eq!(runs(), before, "grouped a net with no fill");
    // With fill, it groups.
    model
        .fills
        .push(fill("F.Cu", "main", vec![rect(0.0, 0.0, 1.0, 1.0)]));
    plan_gnd(&model, &default_rules());
    assert_eq!(runs(), before + 1);
}

// ─── Third review round ──────────────────────────────────────────────────────

/// A via's clauses as KiCad 10.0.8 saves them (pcbnew, `SaveBoard`), and the
/// copper it gives each layer of a four-layer span.
#[test]
fn a_saved_via_keeps_copper_where_kicad_does() {
    use Flash::{IfJoined, No, Yes};
    let span: Vec<String> = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
        .iter()
        .map(|l| l.to_string())
        .collect();
    // Read as the saved reader reads a via.
    let flash = |clauses: &str| {
        let text = format!(
            "(via (at 50 50) (size 1) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") {clauses} (net \"GND\"))"
        );
        saved_via(&span, &parse_sexp(&text).unwrap(), &HashMap::new())
            .unwrap()
            .flash
    };
    assert_eq!(flash(""), [Yes, Yes, Yes, Yes]);
    // Remove unconnected layers except the ends; a zone reached In1's hole.
    assert_eq!(
        flash("(remove_unused_layers yes) (keep_end_layers yes) (zone_layer_connections)"),
        [Yes, IfJoined, IfJoined, Yes]
    );
    assert_eq!(
        flash(
            "(remove_unused_layers yes) (keep_end_layers yes) (zone_layer_connections \"In1.Cu\")"
        ),
        [Yes, Yes, IfJoined, Yes]
    );
    // Remove all unconnected layers, the ends too.
    assert_eq!(
        flash("(remove_unused_layers yes) (keep_end_layers no) (zone_layer_connections \"B.Cu\")"),
        [IfJoined, IfJoined, IfJoined, Yes]
    );
    // The ends alone, whatever connects.
    assert_eq!(
        flash("(start_end_only yes) (zone_layer_connections)"),
        [Yes, No, No, Yes]
    );
    // A file that records no zone connections cannot say which zones
    // flashed the via: every layer keeps its copper.
    assert_eq!(
        flash("(remove_unused_layers) (keep_end_layers)"),
        [Yes, Yes, Yes, Yes]
    );
    // The later clause wins, as in KiCad's parser.
    assert_eq!(
        flash("(keep_end_layers yes) (remove_unused_layers no) (zone_layer_connections)"),
        [Yes, Yes, Yes, Yes]
    );
}

/// A 1.0 / 0.3 GND via on F.Cu main fill, and an In1.Cu GND fill whose edge
/// is 0.45 mm from the via's centre: inside its 0.5 mm copper, outside its
/// 0.15 mm hole. KiCad 10.0.8 leaves that layer bare when it removes
/// unconnected layers (DRC: `via_dangling`), and flashes it when it keeps
/// them all or something joins the via there.
#[test]
fn a_fill_reaching_a_bare_via_layer_is_not_joined() {
    let model_with = |flash: [Flash; 4], track: Option<&str>| {
        let mut model = four_layer_model();
        model.nets = ["GND".to_string()].into();
        model.net_zones = vec!["main".to_string(), "island".to_string()];
        model.fills = vec![
            fill("F.Cu", "main", vec![rect(40.0, 40.0, 60.0, 60.0)]),
            fill("In1.Cu", "island", vec![rect(50.45, 40.0, 60.0, 60.0)]),
        ];
        let mut via = Via::uniform(
            (50.0, 50.0),
            0.5,
            0.15,
            model.copper.clone(),
            Some("GND".into()),
        );
        via.flash = flash.to_vec();
        model.vias.push(via);
        if let Some(layer) = track {
            model.tracks.push(Track {
                a: (50.0, 50.0),
                b: (45.0, 50.0),
                half_width: 0.1,
                layer: layer.to_string(),
                net: Some("GND".into()),
                sag: 0.0,
            });
        }
        model
    };
    let islands = |model: &Model| plan_gnd(model, &default_rules())["island_count"].clone();
    use Flash::{IfJoined, No, Yes};
    assert_eq!(islands(&model_with([Yes, Yes, Yes, Yes], None)), 0);
    assert_eq!(
        islands(&model_with([Yes, IfJoined, IfJoined, Yes], None)),
        1
    );
    // A GND track on In1.Cu ending on the via makes KiCad flash it there.
    assert_eq!(
        islands(&model_with([Yes, IfJoined, IfJoined, Yes], Some("In1.Cu"))),
        0
    );
    // On another layer it does not.
    assert_eq!(
        islands(&model_with([Yes, IfJoined, IfJoined, Yes], Some("In2.Cu"))),
        1
    );
    // Ends only: nothing flashes an inner layer.
    assert_eq!(islands(&model_with([Yes, No, No, Yes], Some("In1.Cu"))), 1);

    // A GND pad on In1.Cu reaching the via, outside the island fill, flashes
    // it there too; on In2.Cu it does not.
    for (layer, want) in [("In1.Cu", 0), ("In2.Cu", 1)] {
        let mut model = model_with([Yes, IfJoined, IfJoined, Yes], None);
        model.pads.push(pad(
            "U1",
            Some("GND"),
            (49.0, 50.0),
            rect(-0.6, -0.6, 0.6, 0.6),
            &[layer],
        ));
        assert_eq!(islands(&model), want, "pad on {layer}");
    }
    // So does a buried GND via (In1.Cu to In2.Cu) touching it, outside the
    // island fill.
    let buried = |x: f64| {
        let layers = vec!["In1.Cu".to_string(), "In2.Cu".to_string()];
        Via::uniform((x, 50.0), 0.4, 0.1, layers, Some("GND".into()))
    };
    let mut model = model_with([Yes, IfJoined, IfJoined, Yes], None);
    model.vias.push(buried(49.2));
    assert_eq!(islands(&model), 0);
    // A via joins another only on a layer both can have copper on: the
    // buried via in the island fill touches the through via's In1.Cu and
    // In2.Cu, which an ends-only via never has.
    for (flash, want) in [([Yes, No, No, Yes], 1), ([Yes; 4], 0)] {
        let mut model = model_with(flash, None);
        model.fills[1] = fill("In1.Cu", "island", vec![rect(50.6, 40.0, 60.0, 60.0)]);
        model.vias.push(buried(50.8));
        assert_eq!(islands(&model), want, "{flash:?}");
    }
}

/// A bare via layer still keeps its full copper for clearance: KiCad flashes
/// it again when something connects there.
#[test]
fn a_bare_via_layer_still_keeps_clearance() {
    let mut model = four_layer_model();
    model.nets = ["GND".to_string(), "SIG".to_string()].into();
    model.fills = vec![fill("F.Cu", "main", vec![rect(0.0, 0.0, 20.0, 20.0)])];
    let mut via = Via::uniform(
        (10.0, 10.0),
        0.5,
        0.15,
        model.copper.clone(),
        Some("SIG".into()),
    );
    via.flash = vec![Flash::Yes, Flash::No, Flash::No, Flash::Yes];
    model.vias.push(via);
    let rules = default_rules();
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    // 0.3 + 0.5 + 0.2 = 1.0 mm between centres, on every layer.
    assert!(!site_clear(&planner, (10.0, 11.0 - 0.001)));
    assert!(site_clear(&planner, (10.0, 11.0 + 0.001)));
}

#[test]
fn a_saved_pad_of_no_size_is_skipped_not_a_panic() {
    // The fixture's first pad as an oval of negative, no, zero-width,
    // not-a-number and infinite size.
    for size in [
        "(size -1 1)",
        "(size 0 0)",
        "(size 0 1)",
        "(size NaN 1)",
        "(size inf 1)",
    ] {
        let text = FIXTURE.replacen(
            "(pad \"1\" smd rect\n\t\t\t(at 0 0)\n\t\t\t(size 1 1)",
            &format!("(pad \"1\" smd oval\n\t\t\t(at 0 0)\n\t\t\t{size}"),
            1,
        );
        assert_ne!(text, FIXTURE);
        let base = saved_model(FIXTURE, "GND").unwrap();
        let model = saved_model(&text, "GND").unwrap();
        assert_eq!(model.skipped.get("pad"), Some(&1), "{size}");
        assert_eq!(model.pads.len() + 1, base.pads.len(), "{size}");
        let body = plan_gnd(&model, &default_rules());
        assert_eq!(body["coverage"]["status"], "partial", "{size}: {body:#}");
    }
    // A pad stack entry of negative size skips its pad too.
    let content = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"
    );
    let text = content.replacen(
        "(shape circle)\n\t\t\t\t\t(size 2 2)",
        "(shape oval)\n\t\t\t\t\t(size -2 2)",
        1,
    );
    assert_ne!(text, content);
    let model = saved_model(&text, "GND").unwrap();
    assert_eq!(model.skipped.get("pad"), Some(&1));
    assert!(
        !model
            .pads
            .iter()
            .any(|p| p.number == "1" && dist(p.center, (100.0, 50.0)) < 1e-9)
    );
}

#[test]
fn a_live_pad_of_no_size_is_skipped_not_a_panic() {
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let nm = |v: f64| (v * 1e6).round() as i64;
    for (w, h) in [(-1.0, 1.0), (0.0, 0.0)] {
        let pad = board::Pad {
            number: "1".into(),
            position: Some(common::Vector2 {
                x_nm: nm(10.0),
                y_nm: nm(10.0),
            }),
            r#type: board::PadType::PtSmd as i32,
            pad_stack: Some(board::PadStack {
                layers: vec![board::BoardLayer::BlFCu as i32],
                copper_layers: vec![board::PadStackLayer {
                    layer: board::BoardLayer::BlFCu as i32,
                    shape: board::PadStackShape::PssOval as i32,
                    size: Some(common::Vector2 {
                        x_nm: nm(w),
                        y_nm: nm(h),
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut model = four_layer_model();
        assert!(live_pad(&mut model, "U1", &pad).is_none(), "{w} x {h}");
        assert!(model.pads.is_empty());
    }
}

#[test]
fn a_live_circle_pad_is_checked_by_its_size_as_sent() {
    // KiCad sends a circle's diameter twice; one of 1 by -1 is not a circle
    // of 1, and one of 1 by 1 is.
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let nm = |v: f64| (v * 1e6).round() as i64;
    for (h, drawn) in [(-1.0, false), (0.0, false), (1.0, true)] {
        let pad = board::Pad {
            number: "1".into(),
            position: Some(common::Vector2 {
                x_nm: nm(10.0),
                y_nm: nm(10.0),
            }),
            r#type: board::PadType::PtSmd as i32,
            pad_stack: Some(board::PadStack {
                layers: vec![board::BoardLayer::BlFCu as i32],
                copper_layers: vec![board::PadStackLayer {
                    layer: board::BoardLayer::BlFCu as i32,
                    shape: board::PadStackShape::PssCircle as i32,
                    size: Some(common::Vector2 {
                        x_nm: nm(1.0),
                        y_nm: nm(h),
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut model = four_layer_model();
        assert_eq!(live_pad(&mut model, "U1", &pad).is_some(), drawn, "1 x {h}");
        assert_eq!(model.pads.len(), usize::from(drawn), "1 x {h}");
    }
}

#[test]
fn a_saved_circle_pad_is_checked_by_its_size_as_written() {
    // The fixture's first pad as a circle of 1 by -1, 1 by NaN and 1 by 0:
    // skipped, though its width alone would draw.
    for size in ["(size 1 -1)", "(size 1 NaN)", "(size 1 0)"] {
        let text = FIXTURE.replacen(
            "(pad \"1\" smd rect\n\t\t\t(at 0 0)\n\t\t\t(size 1 1)",
            &format!("(pad \"1\" smd circle\n\t\t\t(at 0 0)\n\t\t\t{size}"),
            1,
        );
        assert_ne!(text, FIXTURE);
        let model = saved_model(&text, "GND").unwrap();
        assert_eq!(model.skipped.get("pad"), Some(&1), "{size}");
    }
}

#[test]
fn a_saved_pad_offset_that_does_not_read_skips_the_pad() {
    // The fixture's first pad as a through-hole pad whose drill offset is
    // written but not two finite numbers: skipped, not drawn at its centre.
    let pad = "(pad \"1\" smd rect\n\t\t\t(at 0 0)\n\t\t\t(size 1 1)";
    let with = |drill: &str| {
        let text = FIXTURE.replacen(
            pad,
            &format!("(pad \"1\" thru_hole rect\n\t\t\t(at 0 0)\n\t\t\t(size 1 1)\n\t\t\t{drill}"),
            1,
        );
        assert_ne!(text, FIXTURE);
        saved_model(&text, "GND").unwrap()
    };
    let base = with("(drill 0.4)");
    assert_eq!(base.skipped.get("pad"), None);
    for drill in [
        "(drill 0.4 (offset NaN 0))",
        "(drill 0.4 (offset 0 inf))",
        "(drill 0.4 (offset 0.1))",
    ] {
        let model = with(drill);
        assert_eq!(model.skipped.get("pad"), Some(&1), "{drill}");
        assert_eq!(model.pads.len() + 1, base.pads.len(), "{drill}");
    }
    // One that reads moves the land off the pad's centre.
    let moved = with("(drill 0.4 (offset 0.1 0))");
    assert_eq!(moved.skipped.get("pad"), None);
    let offset = |m: &Model| {
        m.pads
            .iter()
            .map(|p| dist(p.land_center, p.center))
            .fold(0.0, f64::max)
    };
    assert!((offset(&moved) - 0.1).abs() < 1e-9, "{}", offset(&moved));
    // So does a trapezoid's delta that does not read; one that does widens it.
    let trapezoid = |delta: &str| {
        let text = FIXTURE.replacen(
            pad,
            &format!("(pad \"1\" smd trapezoid\n\t\t\t(at 0 0)\n\t\t\t(size 1 1)\n\t\t\t{delta}"),
            1,
        );
        assert_ne!(text, FIXTURE);
        saved_model(&text, "GND").unwrap()
    };
    assert_eq!(trapezoid("(rect_delta NaN 0)").skipped.get("pad"), Some(&1));
    assert_eq!(trapezoid("(rect_delta 0 0.2)").skipped.get("pad"), None);
    // A pad stack entry's offset or size that does not read skips the pad
    // too; it is not replaced by the pad's own.
    let content = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"
    );
    for (from, to) in [
        (
            "(shape circle)\n\t\t\t\t\t(size 2 2)",
            "(shape circle)\n\t\t\t\t\t(size 2 2)\n\t\t\t\t\t(offset NaN 0)",
        ),
        (
            "(shape circle)\n\t\t\t\t\t(size 2 2)",
            "(shape circle)\n\t\t\t\t\t(size two 2)",
        ),
    ] {
        let text = content.replacen(from, to, 1);
        assert_ne!(text, content);
        let model = saved_model(&text, "GND").unwrap();
        assert_eq!(model.skipped.get("pad"), Some(&1), "{to}");
    }
}

#[test]
fn a_via_site_keeps_the_copper_to_edge_clearance() {
    // A board edge at x = 10, and a 0.5 mm copper-to-edge minimum: a 0.6 mm
    // via's centre keeps 0.3 + 0.5 = 0.8 mm from it.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND"],
    );
    let mut rules = default_rules();
    rules.copper_edge_clearance = 0.5;
    model.edges = chain_edges(&[(10.0, 0.0), (10.0, 20.0)], false, 0.0);
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(!site_clear(&planner, (10.8 - 0.001, 5.0)));
    assert!(site_clear(&planner, (10.8 + 0.001, 5.0)));
    // An arc's chord may be its sagitta inside the true edge.
    model.edges = chain_edges(&[(10.0, 0.0), (10.0, 20.0)], false, 0.004);
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(!site_clear(&planner, (10.804 - 0.001, 5.0)));
    assert!(site_clear(&planner, (10.804 + 0.001, 5.0)));
}

// ─── Maintainer review ───────────────────────────────────────────────────────

/// Main F.Cu fill, and an island piece elsewhere linked to it only through
/// GND copper `link` adds.
fn linked_island(island_layer: &str, link: impl FnOnce(&mut Model)) -> Value {
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 10.0)],
        &["GND"],
    );
    model.fills.push(fill(
        island_layer,
        "island",
        vec![rect(30.0, 0.0, 40.0, 10.0)],
    ));
    link(&mut model);
    plan_gnd(&model, &default_rules())
}

fn gnd_track(a: P, b: P, layer: &str) -> Track {
    Track {
        a,
        b,
        half_width: 0.1,
        sag: 0.0,
        layer: layer.to_string(),
        net: Some("GND".into()),
    }
}

#[test]
fn island_joined_only_through_a_via_and_track_is_connected() {
    // A GND via in main F.Cu fill, and a B.Cu GND track from it into the
    // B.Cu island: only the via–track join links them.
    let body = linked_island("B.Cu", |model| {
        model.vias.push(Via::uniform(
            (5.0, 5.0),
            0.3,
            0.15,
            model.copper.clone(),
            Some("GND".into()),
        ));
        model
            .tracks
            .push(gnd_track((5.0, 5.0), (35.0, 5.0), "B.Cu"));
    });
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["island_count"], 0, "{body:#}");
}

#[test]
fn island_joined_only_through_two_tracks_is_connected() {
    // Two F.Cu GND tracks joined end to end, one in main fill, the other in
    // the F.Cu island: only the track–track join links them.
    let body = linked_island("F.Cu", |model| {
        model
            .tracks
            .push(gnd_track((10.0, 5.0), (25.0, 5.0), "F.Cu"));
        model
            .tracks
            .push(gnd_track((25.0, 5.0), (35.0, 5.0), "F.Cu"));
    });
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["island_count"], 0, "{body:#}");
}

fn sig_area(layer: &str, ring: Vec<P>) -> Area {
    Area {
        layer: layer.to_string(),
        bbox: BBox::of(ring.iter().copied()).unwrap(),
        ring,
        net: Some("SIG".into()),
    }
}

#[test]
fn a_fallback_track_keeps_clear_of_another_nets_copper_shape() {
    // A SIG copper area across every path from J1 east to main fill, on the
    // island's layer: no track can cross it.
    let mut model = track_only_board();
    model.nets.insert("SIG".into());
    model.areas = vec![sig_area("B.Cu", rect(10.8, 0.0, 11.2, 20.0))];
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "unresolved",
        "{body:#}"
    );
    // On F.Cu the track runs under it on B.Cu, and the via lands clear of it.
    model.areas = vec![sig_area("F.Cu", rect(10.8, 0.0, 11.2, 20.0))];
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "track_and_via",
        "{body:#}"
    );
    let via = point(&body["plan"]["vias"][0]["position"]);
    assert!(
        rect_dist(via, 10.8, 0.0, 11.2, 20.0) >= 0.3 + 0.2 - 1e-9,
        "{via:?}"
    );
    // A GND shape is the net's own copper.
    model.areas = vec![Area {
        net: Some("GND".into()),
        ..sig_area("B.Cu", rect(10.8, 0.0, 11.2, 20.0))
    }];
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(
        body["islands"][0]["proposal"]["kind"], "track_and_via",
        "{body:#}"
    );
}

#[test]
fn a_via_site_keeps_clear_of_the_inside_of_a_copper_shape() {
    // A filled SIG square 4 mm across: its middle is 2 mm from its outline,
    // so only the area, not the outline, keeps a via out of it.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND", "SIG"],
    );
    model.areas = vec![sig_area("B.Cu", rect(8.0, 8.0, 12.0, 12.0))];
    let rules = default_rules();
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(!site_clear(&planner, (10.0, 10.0)));
    // 0.3 + 0.2 from its edge.
    assert!(!site_clear(&planner, (12.5 - 0.001, 10.0)));
    assert!(site_clear(&planner, (12.5 + 0.001, 10.0)));
    // A GND one is the net's own copper.
    model.areas[0].net = Some("GND".into());
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    assert!(site_clear(&planner, (10.0, 10.0)));
}

#[test]
fn copper_of_no_net_keeps_the_default_class_clearance() {
    // GND in a 0.2 mm class, Default 0.5 mm: a netless shape keeps 0.5 mm,
    // as KiCad's net 0 is in the Default class.
    let mut model = board(
        &["F.Cu", "B.Cu"],
        vec![rect(0.0, 0.0, 20.0, 20.0)],
        &["GND"],
    );
    model.tracks.push(Track {
        net: None,
        ..gnd_track((10.0, 0.0), (10.0, 20.0), "B.Cu")
    });
    let mut rules = default_rules();
    class_clearance(&mut rules, 0.5);
    rules.classes.push(NetClass {
        name: "Power".into(),
        priority: 0,
        clearance: Some(0.2),
        track_width: None,
        via_diameter: None,
        via_drill: None,
    });
    rules.assignments.insert("GND".into(), vec!["Power".into()]);
    let planner = planner_for(&model, &rules, (0.6, 0.3));
    // 0.3 + 0.5 + 0.1 from its centre line.
    assert!(!site_clear(&planner, (10.9 - 0.001, 5.0)));
    assert!(site_clear(&planner, (10.9 + 0.001, 5.0)));
}

/// The fixture with copper graphics and text that pcbnew added to the
/// stitching board (its README).
const COPPER_GRAPHICS: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/zone_stitching_copper_graphics_kicad10.kicad_pcb"
);

#[test]
fn copper_shapes_and_text_are_read_from_the_saved_board() {
    let base = saved_model(FIXTURE, "GND").unwrap();
    let model = saved_model(COPPER_GRAPHICS, "GND").unwrap();
    // The filled SIG polygon on B.Cu and LG1's filled triangle of no net on
    // F.Cu are areas.
    let mut areas: Vec<(&str, Option<&str>, usize)> = model
        .areas
        .iter()
        .map(|a| (a.layer.as_str(), a.net.as_deref(), a.ring.len()))
        .collect();
    areas.sort();
    assert_eq!(
        areas,
        [("B.Cu", Some("SIG"), 8), ("F.Cu", None, 3)],
        "{areas:?}"
    );
    // Their outlines and the GND rectangle's are tracks of their stroke
    // width; the silk line is nothing.
    // (The board's own tracks are 0.25 mm wide.)
    let added: Vec<(&str, Option<&str>, f64)> = model
        .tracks
        .iter()
        .filter(|t| (t.half_width - 0.125).abs() > 1e-9)
        .map(|t| (t.layer.as_str(), t.net.as_deref(), t.half_width))
        .collect();
    let count = |layer: &str, net: Option<&str>, hw: f64| {
        added
            .iter()
            .filter(|t| t.0 == layer && t.1 == net && (t.2 - hw).abs() < 1e-9)
            .count()
    };
    assert_eq!(added.len(), 8 + 4 + 3, "{added:?}");
    assert_eq!(model.tracks.len(), base.tracks.len() + added.len());
    assert_eq!(count("B.Cu", Some("SIG"), 0.0), 8, "{added:?}");
    assert_eq!(count("F.Cu", Some("GND"), 0.05), 4, "{added:?}");
    assert_eq!(count("F.Cu", None, 0.05), 3, "{added:?}");
    // The Bézier curve does not read. The copper text is "LOGO" on F.Cu,
    // LG1's "G" on B.Cu and its shown B.Cu reference; not its hidden F.Cu
    // value or the silk text.
    assert_eq!(model.skipped.get("copper shape"), Some(&1));
    assert_eq!(base.copper_text, 0);
    assert_eq!(model.copper_text, 3);
}

#[test]
fn a_footprints_copper_shape_is_placed_on_the_board() {
    // LG1 is at (110, 75), turned 90 degrees; pcbnew puts its triangle,
    // (0, 0), (1, 0) and (1, 1) in its own frame, at these board points.
    let model = saved_model(COPPER_GRAPHICS, "GND").unwrap();
    let ring = &model.areas.iter().find(|a| a.layer == "F.Cu").unwrap().ring;
    assert_eq!(ring.len(), 3, "{ring:?}");
    for (got, want) in ring
        .iter()
        .zip([(110.0, 75.0), (110.0, 74.0), (111.0, 74.0)])
    {
        assert!(dist(*got, want) < 1e-9, "{ring:?}");
    }
}

#[test]
fn a_footprints_copper_text_and_fields_are_counted_unless_hidden() {
    // MK1 in the keep-out fixture: "1" on F.Cu and "2" on B.Cu.
    let fixture = include_str!(
        "../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb"
    );
    assert_eq!(saved_model(fixture, "GND").unwrap().copper_text, 2);
    // Its hidden reference moved to F.Cu is still not copper.
    let moved = fixture.replacen(
        "\"MK1\"\n\t\t\t(at 0 1.27 0)\n\t\t\t(layer \"F.SilkS\")",
        "\"MK1\"\n\t\t\t(at 0 1.27 0)\n\t\t\t(layer \"F.Cu\")",
        1,
    );
    assert_ne!(moved, fixture);
    assert_eq!(saved_model(&moved, "GND").unwrap().copper_text, 2);
    // Shown (`hide no`), it is; with its "2" hidden by the older bare `hide`
    // flag, two; and its "1" hidden in its effects as KiCad 7 wrote it, one.
    let shown = moved.replacen(
        "(layer \"F.Cu\")\n\t\t\t(hide yes)",
        "(layer \"F.Cu\")\n\t\t\t(hide no)",
        1,
    );
    assert_ne!(shown, moved);
    assert_eq!(saved_model(&shown, "GND").unwrap().copper_text, 3);
    let text = shown.replacen("(fp_text user \"2\"", "(fp_text user \"2\" hide", 1);
    assert_eq!(saved_model(&text, "GND").unwrap().copper_text, 2);
    let effects = "(thickness 0.2)\n\t\t\t\t)\n\t\t\t)";
    let hidden = text.replacen(
        effects,
        "(thickness 0.2)\n\t\t\t\t)\n\t\t\t\thide\n\t\t\t)",
        1,
    );
    assert_ne!(hidden, text);
    assert_eq!(saved_model(&hidden, "GND").unwrap().copper_text, 1);
}

#[test]
fn copper_text_makes_a_plan_partial_and_is_named_unchecked() {
    // The keep-out fixture's answer adds copper next to MK1's copper text.
    let fixture = include_str!(
        "../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb"
    );
    let body = plan_gnd(&saved_model(fixture, "GND").unwrap(), &default_rules());
    assert!(
        !body["plan"]["vias"].as_array().unwrap().is_empty(),
        "{body:#}"
    );
    assert_eq!(body["coverage"]["status"], "partial", "{body:#}");
    assert!(
        body["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("copper_text")),
        "{body:#}"
    );
    let named = body["not_checked"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().starts_with("2 copper text item(s)"));
    assert!(named, "{body:#}");
    // A plan that adds nothing is not limited by it.
    let mut model = board(&["F.Cu", "B.Cu"], vec![rect(0.0, 0.0, 9.0, 9.0)], &["GND"]);
    model.copper_text = 1;
    let body = plan_gnd(&model, &default_rules());
    assert_eq!(body["status"], "connected", "{body:#}");
    assert_eq!(body["coverage"]["status"], "complete", "{body:#}");
}

#[test]
fn a_fallback_track_avoids_a_saved_copper_shape() {
    // On the stitching board, the U2 island gets a B.Cu track from (144, 65)
    // to a via at (144, 64.2). The fixture's filled SIG polygon on B.Cu, tied
    // to U2's SIG pad, crosses that path, and KiCad refilled around it: the
    // plan turns away from it.
    let polygon = [
        (144.15, 64.35),
        (142.8, 64.35),
        (142.8, 68.05),
        (143.8, 68.05),
        (143.8, 67.95),
        (142.9, 67.95),
        (142.9, 64.45),
        (144.15, 64.45),
    ];
    let crossing = |body: &Value| {
        body["plan"]["tracks"].as_array().unwrap().iter().any(|t| {
            let (a, b) = (point(&t["start"]), point(&t["end"]));
            ring_seg_dist(&polygon, a, b) < 0.1 + 0.2 - 1e-9
        })
    };
    let before = plan_gnd(&saved_model(FIXTURE, "GND").unwrap(), &default_rules());
    assert!(crossing(&before), "{before:#}");
    let after = plan_gnd(
        &saved_model(COPPER_GRAPHICS, "GND").unwrap(),
        &default_rules(),
    );
    assert!(!crossing(&after), "{after:#}");
    // Every via it proposes keeps clear of the polygon on every layer.
    for via in after["plan"]["vias"].as_array().unwrap() {
        let p = point(&via["position"]);
        assert!(ring_point_dist(&polygon, p) >= 0.3 + 0.2 - 1e-6, "{p:?}");
    }
}

#[test]
fn copper_shapes_and_text_are_read_from_kicads_live_board() {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let nm = |v: f64| (v * 1e6).round() as i64;
    let vec2 = |x: f64, y: f64| common::Vector2 {
        x_nm: nm(x),
        y_nm: nm(y),
    };
    let shape = |layer: board::BoardLayer, fill: common::GraphicFillType, net: &str| {
        board::BoardGraphicShape {
            layer: layer as i32,
            net: Some(board::Net {
                name: net.into(),
                ..Default::default()
            }),
            shape: Some(common::GraphicShape {
                attributes: Some(common::GraphicAttributes {
                    stroke: Some(common::StrokeAttributes {
                        width: Some(common::Distance { value_nm: nm(0.2) }),
                        ..Default::default()
                    }),
                    fill: Some(common::GraphicFillAttributes {
                        fill_type: fill as i32,
                        ..Default::default()
                    }),
                }),
                start_ending: None,
                end_ending: None,
                geometry: Some(common::graphic_shape::Geometry::Rectangle(
                    common::GraphicRectangleAttributes {
                        top_left: Some(vec2(1.0, 1.0)),
                        bottom_right: Some(vec2(3.0, 3.0)),
                        ..Default::default()
                    },
                )),
            }),
            ..Default::default()
        }
    };
    let text = |layer: board::BoardLayer| board::BoardText {
        layer: layer as i32,
        ..Default::default()
    };
    let field = |layer: board::BoardLayer, visible: bool| board::Field {
        text: Some(text(layer)),
        visible,
        ..Default::default()
    };
    let footprint = board::FootprintInstance {
        reference_field: Some(field(board::BoardLayer::BlFCu, true)),
        value_field: Some(field(board::BoardLayer::BlFCu, false)),
        definition: Some(board::Footprint {
            items: vec![
                pack_any(
                    &text(board::BoardLayer::BlBCu),
                    "kiapi.board.types.BoardText",
                ),
                pack_any(
                    &shape(
                        board::BoardLayer::BlBCu,
                        common::GraphicFillType::GftUnfilled,
                        "",
                    ),
                    "kiapi.board.types.BoardGraphicShape",
                ),
                pack_any(
                    &field(board::BoardLayer::BlBCu, true),
                    "kiapi.board.types.Field",
                ),
                pack_any(
                    &field(board::BoardLayer::BlBCu, false),
                    "kiapi.board.types.Field",
                ),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let items = [
        pack_any(
            &shape(
                board::BoardLayer::BlFCu,
                common::GraphicFillType::GftFilled,
                "SIG",
            ),
            "kiapi.board.types.BoardGraphicShape",
        ),
        pack_any(
            &text(board::BoardLayer::BlFCu),
            "kiapi.board.types.BoardText",
        ),
        pack_any(
            &text(board::BoardLayer::BlFSilkS),
            "kiapi.board.types.BoardText",
        ),
        pack_any(
            &shape(
                board::BoardLayer::BlFSilkS,
                common::GraphicFillType::GftFilled,
                "",
            ),
            "kiapi.board.types.BoardGraphicShape",
        ),
        pack_any(&footprint, "kiapi.board.types.FootprintInstance"),
    ];
    let mut model = Model {
        copper: vec!["F.Cu".into(), "B.Cu".into()],
        ..Default::default()
    };
    let mut custom = Vec::new();
    for item in &items {
        live_item(
            &mut model,
            item,
            "GND",
            FootprintZoneFrame::Board,
            &mut custom,
        );
    }
    // The filled SIG rectangle is an area and four tracks; the footprint's
    // unfilled one of no net four tracks.
    assert_eq!(model.areas.len(), 1, "{:#?}", model.areas);
    assert_eq!(model.areas[0].net.as_deref(), Some("SIG"));
    assert_eq!(model.areas[0].layer, "F.Cu");
    let on = |layer: &str| model.tracks.iter().filter(|t| t.layer == layer).count();
    assert_eq!((on("F.Cu"), on("B.Cu")), (4, 4), "{:#?}", model.tracks);
    assert!(
        model
            .tracks
            .iter()
            .all(|t| (t.half_width - 0.1).abs() < 1e-9)
    );
    // F.Cu board text, the footprint's B.Cu text, its visible user field and
    // its visible reference; not the silk text, the silk shape, the hidden
    // field or the hidden value.
    assert_eq!(model.copper_text, 4);
    assert!(model.skipped.is_empty(), "{:?}", model.skipped);
}

/// A live Edge.Cuts polygon's edges carry its arcs' largest chord error, as
/// a saved `gr_poly`'s do: the radius 1000 mm arc over 330° capped at
/// [`MAX_ARC_CHORDS`] about 0.004 mm, more than its small closing arc; a
/// polygon of straight sides none.
#[test]
fn a_live_edge_polygon_keeps_its_arcs_chord_error() {
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let v = |x: f64, y: f64| common::Vector2 {
        x_nm: (x * 1e6).round() as i64,
        y_nm: (y * 1e6).round() as i64,
    };
    let arc = |s: (f64, f64), m: (f64, f64), e: (f64, f64)| common::PolyLineNode {
        geometry: Some(common::poly_line_node::Geometry::Arc(
            common::ArcStartMidEnd {
                start: Some(v(s.0, s.1)),
                mid: Some(v(m.0, m.1)),
                end: Some(v(e.0, e.1)),
            },
        )),
    };
    let point = |x: f64, y: f64| common::PolyLineNode {
        geometry: Some(common::poly_line_node::Geometry::Point(v(x, y))),
    };
    let edge_polygon = |nodes: Vec<common::PolyLineNode>| board::BoardGraphicShape {
        layer: board::BoardLayer::BlEdgeCuts as i32,
        shape: Some(common::GraphicShape {
            attributes: None,
            start_ending: None,
            end_ending: None,
            geometry: Some(common::graphic_shape::Geometry::Polygon(common::PolySet {
                polygons: vec![common::PolygonWithHoles {
                    outline: Some(common::PolyLine {
                        nodes,
                        closed: true,
                    }),
                    holes: Vec::new(),
                }],
            })),
        }),
        ..Default::default()
    };
    let (s, e) = ((965.9258263, 258.8190451), (965.9258263, -258.8190451));
    let curved = edge_polygon(vec![arc(s, (-1000.0, 0.0), e), arc(e, (980.0, 0.0), s)]);
    let mut model = Model::default();
    live_graphic(&mut model, &curved);
    assert!(model.edges.len() > 1000, "{}", model.edges.len());
    let sag = model.edges[0].sag;
    assert!(sag > 0.003, "{sag}");
    assert!(model.edges.iter().all(|e| e.sag == sag));

    let straight = edge_polygon(vec![point(0.0, 0.0), point(10.0, 0.0), point(10.0, 10.0)]);
    let mut model = Model::default();
    live_graphic(&mut model, &straight);
    assert_eq!(model.edges.len(), 3);
    assert!(model.edges.iter().all(|e| e.sag == 0.0));
}

#[test]
fn a_live_copper_polygons_holes_are_not_filled() {
    use kiapi::board::types as board;
    use kiapi::common::types as common;
    let nm = |v: f64| (v * 1e6).round() as i64;
    let line = |x0: f64, y0: f64, x1: f64, y1: f64| common::PolyLine {
        nodes: [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .into_iter()
            .map(|(x, y)| common::PolyLineNode {
                geometry: Some(common::poly_line_node::Geometry::Point(common::Vector2 {
                    x_nm: nm(x),
                    y_nm: nm(y),
                })),
            })
            .collect(),
        closed: true,
    };
    // Two filled polygons, the first with a hole.
    let shape = board::BoardGraphicShape {
        layer: board::BoardLayer::BlBCu as i32,
        shape: Some(common::GraphicShape {
            attributes: Some(common::GraphicAttributes {
                stroke: None,
                fill: Some(common::GraphicFillAttributes {
                    fill_type: common::GraphicFillType::GftFilled as i32,
                    ..Default::default()
                }),
            }),
            start_ending: None,
            end_ending: None,
            geometry: Some(common::graphic_shape::Geometry::Polygon(common::PolySet {
                polygons: vec![
                    common::PolygonWithHoles {
                        outline: Some(line(0.0, 0.0, 10.0, 10.0)),
                        holes: vec![line(4.0, 4.0, 6.0, 6.0)],
                    },
                    common::PolygonWithHoles {
                        outline: Some(line(20.0, 0.0, 30.0, 10.0)),
                        holes: Vec::new(),
                    },
                ],
            })),
        }),
        ..Default::default()
    };
    let mut model = Model {
        copper: vec!["F.Cu".into(), "B.Cu".into()],
        ..Default::default()
    };
    live_graphic(&mut model, &shape);
    // Each outline is an area; the hole is only edge, four more tracks.
    let areas: Vec<f64> = model.areas.iter().map(|a| a.bbox.min_x).collect();

    assert_eq!(areas, [0.0, 20.0]);
    assert_eq!(model.tracks.len(), 12);
    assert!(
        model
            .tracks
            .iter()
            .all(|t| t.half_width == 0.0 && t.net.is_none())
    );
}

#[test]
fn a_kicad_saved_via_has_copper_where_kicad_flashes_it() {
    // The fixture's six vias, one per way KiCad 10 keeps or removes a via's
    // unconnected layers, and pcbnew 10.0.8's `FlashLayer` for each layer
    // (the fixture's README).
    use Flash::{IfJoined, No, Yes};
    let fixture = include_str!(
        "../../../copperpour-core/tests/fixtures/zone_stitching_via_layers_kicad10.kicad_pcb"
    );
    let model = saved_model(fixture, "GND").unwrap();
    assert_eq!(model.copper, ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
    let kicad: [(f64, [bool; 4], [Flash; 4]); 6] = [
        (5.0, [true, true, true, true], [Yes, Yes, Yes, Yes]),
        (
            10.0,
            [false, true, false, false],
            [IfJoined, Yes, IfJoined, IfJoined],
        ),
        (15.0, [true, true, false, true], [Yes, Yes, IfJoined, Yes]),
        (20.0, [true, false, false, true], [Yes, No, No, Yes]),
        (
            25.0,
            [false, true, true, false],
            [IfJoined, Yes, IfJoined, IfJoined],
        ),
        (
            40.0,
            [false, false, false, false],
            [IfJoined, IfJoined, IfJoined, IfJoined],
        ),
    ];
    let mut vias: Vec<&Via> = model.vias.iter().collect();
    vias.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
    assert_eq!(vias.len(), kicad.len());
    for (via, (x, flashes, read)) in vias.into_iter().zip(kicad) {
        assert_eq!(via.at, (x, 10.0));
        for (i, layer) in model.copper.iter().enumerate() {
            let flash = via.flash_on(layer);
            assert_eq!(flash, read[i], "via at x = {x} on {layer}");
            // A layer read as bare until joined has copper where a GND track
            // joins the via there, as KiCad's does.
            let joined = model.tracks.iter().any(|t| {
                t.layer == *layer
                    && t.net.as_deref() == Some("GND")
                    && point_segment_distance(via.at, t.a, t.b) <= t.half_width + 1e-9
            });
            let copper = flash == Yes || flash == IfJoined && joined;
            assert_eq!(copper, flashes[i], "via at x = {x} on {layer}");
        }
    }
}

#[test]
fn a_kicad_10_99_board_reads_like_its_kicad_10_original() {
    // KiCad 10.99 places a footprint with `(transform …)` and writes the
    // outlines of the zones it owns in its own frame; each pair is one board
    // saved by both (`kicad_10_99_footprint_frame/README.md`). Their fills
    // stay in board coordinates.
    const DIR: &str = "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame";
    let pairs = [
        (
            include_str!(
                "../../../copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb"
            ),
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
            ),
        ),
        (
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb"
            ),
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas.kicad_pcb"
            ),
        ),
        (
            include_str!("../../../copperpour-sexp/tests/fixtures/pic_programmer.kicad_pcb"),
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/pic_programmer.kicad_pcb"
            ),
        ),
    ];
    for (case, (kicad10, kicad10_99)) in pairs.into_iter().enumerate() {
        let old = saved_model(kicad10, "GND").unwrap();
        let new = saved_model(kicad10_99, "GND").unwrap();
        assert_eq!(old.skipped, new.skipped, "{DIR} pair {case}");
        assert!(!old.pads.is_empty(), "pair {case}");
        assert_eq!(old.pads.len(), new.pads.len(), "pair {case}");
        for (a, b) in old.pads.iter().zip(&new.pads) {
            assert_eq!(
                (&a.reference, &a.number),
                (&b.reference, &b.number),
                "pair {case}"
            );
            assert!(
                dist(a.center, b.center) < 1e-5,
                "pair {case}: {a:?} / {b:?}"
            );
        }
        // The fills, in board coordinates in both files, which may list the
        // zones in another order.
        let sorted = |fills: &[Fill]| {
            let mut fills: Vec<Fill> = fills.to_vec();
            fills.sort_by(|a, b| {
                (&a.zone, &a.layer)
                    .cmp(&(&b.zone, &b.layer))
                    .then(a.region.bbox.min_x.total_cmp(&b.region.bbox.min_x))
                    .then(a.region.bbox.min_y.total_cmp(&b.region.bbox.min_y))
            });
            fills
        };
        let (old_fills, new_fills) = (sorted(&old.fills), sorted(&new.fills));
        assert_eq!(old_fills.len(), new_fills.len(), "pair {case}");
        for (a, b) in old_fills.iter().zip(&new_fills) {
            assert_eq!((&a.layer, &a.zone), (&b.layer, &b.zone), "pair {case}");
            assert_eq!(a.region.edges.len(), b.region.edges.len(), "pair {case}");
            for (e, f) in a.region.edges.iter().zip(&b.region.edges) {
                assert!(
                    dist(e.0, f.0) < 1e-5 && dist(e.1, f.1) < 1e-5,
                    "pair {case}: fill of {} at {e:?} / {f:?}",
                    a.zone
                );
            }
        }
        assert_eq!(old.keepouts.len(), new.keepouts.len(), "pair {case}");
        for (a, b) in old.keepouts.iter().zip(&new.keepouts) {
            assert_eq!(
                (&a.layers, a.vias, a.tracks),
                (&b.layers, b.vias, b.tracks),
                "pair {case}"
            );
            assert_eq!(a.ring.len(), b.ring.len(), "pair {case}");
            for (p, q) in a.ring.iter().zip(&b.ring) {
                assert!(
                    dist(*p, *q) < 1e-5,
                    "pair {case}: {:?} / {:?}",
                    a.ring,
                    b.ring
                );
            }
        }
    }
}

/// `zone_stitching_footprint_keepout` as KiCad 10.99 saved it, with MK1's
/// placement made unreadable (`(scale 2 1)`) and given an Edge.Cuts line, an
/// F.Cu line and a copy of the board's `gnd_front` zone, fills included.
fn kicad_10_99_board_with_an_unplaced_footprint() -> String {
    let board = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
    );
    let zone_start = board.find("\t(zone\n\t\t(net \"GND\")").unwrap();
    let zone_end = zone_start + board[zone_start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
    let zone = &board[zone_start..zone_end];
    let header = "\t(footprint \"Symbol:LayerMarker_2_3.81x2.54mm_TextH1mm_P1.27mm\"\n";
    let fp = board.find(header).unwrap() + header.len();
    let scale = fp + board[fp..].find("(scale 1 1)").unwrap();
    let edge = "\t\t(fp_line (start 0 0) (end 2 0) (stroke (width 0.1) (type solid)) (layer \"Edge.Cuts\") (uuid \"6d0c9b7e-3f43-4d9a-9a43-55b4f1c1e001\"))\n\
                \t\t(fp_line (start 0 1) (end 2 1) (stroke (width 0.2) (type solid)) (layer \"F.Cu\") (uuid \"6d0c9b7e-3f43-4d9a-9a43-55b4f1c1e002\"))\n";
    format!(
        "{}{edge}{zone}{}(scale 2 1){}",
        &board[..fp],
        &board[fp..scale],
        &board[scale + "(scale 1 1)".len()..]
    )
}

#[test]
fn a_footprint_whose_placement_does_not_read_keeps_its_fills_and_counts_what_it_skips() {
    let board = kicad_10_99_board_with_an_unplaced_footprint();
    let original = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
    );
    let before = saved_model(original, "GND").unwrap();
    let model = saved_model(&board, "GND").unwrap();
    // The copied zone's fill, in board coordinates, is read.
    let gnd_front = |model: &Model| {
        model
            .fills
            .iter()
            .filter(|fill| fill.zone == "gnd_front")
            .map(|fill| fill.region.bbox)
            .collect::<Vec<_>>()
    };
    assert_eq!(gnd_front(&before).len(), 1);
    assert_eq!(gnd_front(&model), [gnd_front(&before)[0]; 2]);
    assert_eq!(model.fills.len(), before.fills.len() + 1);
    assert_eq!(model.net_zones.len(), before.net_zones.len() + 1);
    // Its rule area's ring and its Edge.Cuts line, in its frame, are not.
    assert!(model.keepouts.is_empty(), "{:?}", model.keepouts);
    assert!(before.skipped.is_empty(), "{:?}", before.skipped);
    assert_eq!(
        model.skipped,
        BTreeMap::from([
            ("board edge", 1),
            ("copper shape", 1),
            ("footprint rule area", 1)
        ])
    );
}

#[tokio::test]
async fn a_footprint_whose_placement_does_not_read_leaves_coverage_partial() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unplaced_footprint.kicad_pcb");
    std::fs::write(&path, kicad_10_99_board_with_an_unplaced_footprint()).unwrap();
    let (is_error, body) =
        served(json!({ "board": path, "net": "GND", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["coverage"]["status"], "partial", "{body:#}");
    assert_eq!(
        body["skipped_items"],
        json!({ "board edge": 1, "copper shape": 1, "footprint rule area": 1 }),
        "{body:#}"
    );
}

#[tokio::test]
async fn a_footprint_placed_beyond_the_boards_range_is_skipped_and_counted() {
    // `zone_stitching_footprint_keepout` as KiCad 10.99 saved it, with MK1
    // (a footprint rule area) moved to x = 3000 mm and J2 (one pad) to
    // y = 3000 mm, beyond the ±2147 mm KiCad keeps on a board.
    let original = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
    );
    let mut board = original.to_string();
    for (from, to) in [
        ("(translate 123.73 60.6)", "(translate 3000 60.6)"),
        ("(translate 147 77)", "(translate 147 3000)"),
    ] {
        assert_eq!(board.matches(from).count(), 1, "{from}");
        board = board.replace(from, to);
    }
    let before = saved_model(original, "GND").unwrap();
    assert!(before.skipped.is_empty(), "{:?}", before.skipped);
    let model = saved_model(&board, "GND").unwrap();
    assert!(model.keepouts.is_empty(), "{:?}", model.keepouts);
    assert_eq!(model.pads.len(), before.pads.len() - 1);
    assert!(model.pads.iter().all(|pad| pad.reference != "J2"));
    assert_eq!(model.fills.len(), before.fills.len());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("beyond_range.kicad_pcb");
    std::fs::write(&path, &board).unwrap();
    let (is_error, body) =
        served(json!({ "board": path, "net": "GND", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["coverage"]["status"], "partial", "{body:#}");
    assert_eq!(
        body["skipped_items"],
        json!({ "footprint rule area": 1, "pad": 1 }),
        "{body:#}"
    );
}

#[test]
fn a_huge_footprint_rotation_still_places_its_rule_area_with_finite_bounds() {
    let original = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
    );
    let from = "\t\t\t(translate 123.73 60.6)\n\t\t\t(rotate 0)";
    assert_eq!(original.matches(from).count(), 1);
    let huge_board = original.replace(from, "\t\t\t(translate 123.73 60.6)\n\t\t\t(rotate 1e308)");
    let mod_deg = 1e308_f64 % 360.0;
    let mod_board = original.replace(
        from,
        &format!("\t\t\t(translate 123.73 60.6)\n\t\t\t(rotate {mod_deg})"),
    );

    let model = saved_model(&huge_board, "GND").unwrap();
    let expected = saved_model(&mod_board, "GND").unwrap();
    assert_eq!(model.keepouts.len(), 1);
    assert!(model.skipped.is_empty(), "{:?}", model.skipped);
    assert!(
        model.keepouts[0]
            .ring
            .iter()
            .all(|&(x, y)| x.is_finite() && y.is_finite()),
        "{:?}",
        model.keepouts[0].ring
    );
    let bb = model.keepouts[0].bbox;
    let exp_bb = expected.keepouts[0].bbox;
    for (got, exp) in [
        (bb.min_x, exp_bb.min_x),
        (bb.min_y, exp_bb.min_y),
        (bb.max_x, exp_bb.max_x),
        (bb.max_y, exp_bb.max_y),
    ] {
        assert!(got.is_finite(), "{bb:?}");
        assert!((got - exp).abs() < 1e-9, "{bb:?} vs {exp_bb:?}");
    }
}

#[tokio::test]
async fn a_footprint_rule_area_whose_transformed_ring_overflows_is_skipped() {
    let original = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/zone_stitching_footprint_keepout.kicad_pcb"
    );
    let from_transform = "\t\t\t(translate 123.73 60.6)\n\t\t\t(rotate 0)";
    let from_xy = "(xy 2.54 0)";
    assert_eq!(original.matches(from_transform).count(), 1);
    assert_eq!(original.matches(from_xy).count(), 1);
    let board = original
        .replace(
            from_transform,
            "\t\t\t(translate 123.73 60.6)\n\t\t\t(rotate 45)",
        )
        .replace(from_xy, "(xy 1.5e308 1.5e308)");

    let model = saved_model(&board, "GND").unwrap();
    assert!(model.keepouts.is_empty(), "{:?}", model.keepouts);
    assert_eq!(model.skipped, BTreeMap::from([("rule area", 1)]));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overflow_rule_area.kicad_pcb");
    std::fs::write(&path, &board).unwrap();
    let (is_error, body) =
        served(json!({ "board": path, "net": "GND", "board_source": "saved" })).await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["coverage"]["status"], "partial", "{body:#}");
    assert_eq!(body["skipped_items"], json!({ "rule area": 1 }), "{body:#}");
}
