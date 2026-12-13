//! Served checks of `query_pcb_items` against a KiCad double that answers
//! with KiCad 10.0.8's own captures of `pcb_item_transform_kicad10.kicad_pcb`
//! (`pcb_item_transform_kicad10/README.md`): its items, its groups, its
//! enabled layers and KiCad's box of every item and group. The board text it
//! serves is that file. Only an item a test adds, which KiCad never saw, has
//! a box the test states.
use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_refusing;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::gen::kiapi::common::commands;
use copperpour_ipc::gen::kiapi::common::types::{ItemRequestStatus, Kiid, PolySet};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

macro_rules! capture {
    ($file:literal) => {
        include_bytes!(concat!(
            "../../../copperpour-core/tests/fixtures/pcb_item_transform_kicad10/",
            $file
        ))
    };
}

const BOARD: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb"
);
const ITEMS: [&[u8]; 8] = [
    capture!("footprints.ipc.bin"),
    capture!("tracks.ipc.bin"),
    capture!("vias.ipc.bin"),
    capture!("arcs.ipc.bin"),
    capture!("texts.ipc.bin"),
    capture!("text_boxes.ipc.bin"),
    capture!("shapes.ipc.bin"),
    capture!("zones.ipc.bin"),
];
const GROUPS: &[u8] = capture!("groups.ipc.bin");
/// KiCad's `BBM_ITEM_ONLY` boxes of the board's 48 items and 9 groups.
const ITEM_BOXES: &[u8] = capture!("item_boxes.ipc.bin");
const ENABLED_LAYERS: &[u8] = capture!("enabled_layers.ipc.bin");

// The board's items, as its README names them.
const R1: &str = "1246cf7f-374e-404f-934e-571386b0b1a4";
const R1_TRACK: &str = "1fb1cfb9-ba2a-4a62-9725-57dee911eb77";
const R1_VIA: &str = "c7635528-f2bd-4d58-a0e5-8381c5e06ed6";
const U1: &str = "ab4b2e28-2bae-48d6-925a-da00f845a634";
const U1_TRACK: &str = "39d2a434-b469-4cbd-baef-4d738c430b87";
const U1_VIA: &str = "c028a965-c686-44a0-ad6c-735d0846dbaf";
const R2: &str = "b01d0162-75af-4bc0-88ef-b24aeea43f19";
const INNER_TRACK: &str = "9655b5a0-b4c9-4efd-905e-125fdd00ccbb";
const OUTER_TRACK: &str = "d47eaaea-bb7a-44f1-b72d-e8a6b2e4ef52";
const LOCKED_TRACK: &str = "fa2fb718-b36f-407e-9eae-59091f3dd1c2";
const LOCKED_VIA: &str = "75d7c08f-94f1-4131-b32f-152135278086";
const FLAT_TRACK: &str = "a6c9d48a-4c63-4c0f-96ca-d2807e6fd2e1";
const FLAT_VIA: &str = "435ec50a-230b-4d28-a3b7-ef795459dbd2";
/// The three arcs, net ARCS, F.Cu, 0.25 mm wide, in UUID order.
const ARC_200: &str = "c8b9d2dd-6289-4df1-bab0-94a851fc7e92";
const ARC_90: &str = "db3f64f1-8d48-495f-9f16-c9b22153f941";
const ARC_135: &str = "e961c33a-c823-4d2a-84ca-1faa74f8f096";
/// The board's four copper zones, in UUID order, and its two rule areas.
/// zone_gnd is F.Cu, net GND, (112, 110) to (128, 124) mm with a cutout
/// (118, 115) to (122, 119) mm; zone_two_layers is F.Cu and B.Cu; zone_locked
/// is locked. Both rule areas are on F.Cu and B.Cu; the first, 7a19, is locked.
const ZONE_TWO_LAYERS: &str = "3b6f0eec-80e9-4357-9923-b2ef6997b7e5";
const ZONE_GND: &str = "4227b8fa-ac49-4681-beaa-830ab93169f6";
const ZONE_LOCKED: &str = "450aa490-a376-42a6-9416-d6588e2e4a92";
const ZONE_GROUPED: &str = "f97b6dd2-b590-43d7-a952-733d21736975";
const RULE_AREA_LOCKED: &str = "7a19b987-636d-46ec-926d-1773cd7c7808";
const RULE_AREA: &str = "ab6e0302-903f-4143-8626-12509431f43e";
/// KiCad 10.0.8's answers for the teardrop board's zones (three teardrop
/// zones and three pours) and its pads and via; see the README beside them.
const TEARDROP_ZONES: &[u8] =
    include_bytes!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.zones.ipc.bin");
const TEARDROP_COPPER: &[u8] =
    include_bytes!("../../../copperpour-ipc/tests/fixtures/teardrops_kicad10.ipc.bin");
/// KiCad 10.0.8's answer for the two zones of royalblue.kicad_pcb whose
/// outlines are arcs; see the README beside it.
const ARC_ZONES: &[u8] = include_bytes!("../../../copperpour-core/tests/fixtures/models-3d/royalblue.zones.ipc.bin");
/// royalblue.kicad_pcb's zone 5735a8ec-4c09-4701-8363-571f8dfc4353, B.Cu: KiCad
/// 10.0.8's message for an outline of eight arc nodes, quarter circles of 0.25
/// mm radius that round its corners, six convex and two concave, with the
/// straight edges between them implied, in a box (146.88, 99.16) to (150.18,
/// 109.06) mm. Its corner at (150.18, 109.06) mm is the arc from (149.93,
/// 109.06) through (150.106777, 108.986777) to (150.18, 108.81) mm about
/// (149.93, 108.81) mm.
const ARC_ZONE: &str = "5735a8ec-4c09-4701-8363-571f8dfc4353";
/// The kind the served call returns for a read that fails.
const READ_FAILURE: &str = "handler_error";
/// KiCad 10.0.8's answer for a zone on F.SilkS: a zone on no copper layer is
/// a graphical zone (`ZONE::Serialize`, `pcbnew/zone.cpp:262-265`), which
/// `transform_pcb_items` moves. Its net is what KiCad sends, a net of no name;
/// see the README beside it.
const GRAPHICAL_ZONE: &[u8] = include_bytes!("../../../copperpour-core/tests/fixtures/zone_graphical_kicad10.ipc.bin");
/// KiCad 10.0.8's answer for a copper zone on F.Cu on no net; see the README
/// beside it.
const COPPER_ZONE_NO_NET: &[u8] =
    include_bytes!("../../../copperpour-core/tests/fixtures/zone_copper_no_net_kicad10.ipc.bin");
/// The board's eight vias, in UUID order.
const VIAS: [&str; 8] = [
    "396ccf33-8665-426c-aba1-4d97b1a40401",
    FLAT_VIA,
    "7337bfc6-a9a6-4e33-a112-9493eca84890",
    LOCKED_VIA,
    "9b98ffbe-27fe-4b2b-a7b0-9f8699c17720",
    "ab25ca20-e715-4243-9404-8a79df88742a",
    U1_VIA,
    R1_VIA,
];
/// U1, its track and its via. Of the board's other items, only the Edge.Cuts
/// rectangle around the whole board has a box that reaches it.
const U1_BLOCK: [f64; 4] = [121.0, 87.5, 128.0, 92.0];

/// What the double answers with, and what it was asked.
struct Kicad {
    items: Vec<prost_types::Any>,
    groups: Vec<prost_types::Any>,
    /// Boxes of the items a test adds, by KIID: x, y, width and height in mm.
    boxes: BTreeMap<String, [f64; 4]>,
    /// The board text each `SaveDocumentToString` answers with, in turn; the
    /// last one repeats.
    texts: Vec<String>,
    saves: usize,
    sent: Vec<String>,
}

impl Kicad {
    fn board() -> Self {
        let listed = |bytes: &[u8]| commands::GetItemsResponse::decode(bytes).unwrap().items;
        Self {
            items: ITEMS.iter().flat_map(|bytes| listed(bytes)).collect(),
            groups: listed(GROUPS),
            boxes: BTreeMap::new(),
            texts: vec![BOARD.to_string()],
            saves: 0,
            sent: Vec::new(),
        }
    }
}

fn class_of(any: &prost_types::Any) -> Kot {
    match any_type_name(any) {
        FOOTPRINT => Kot::KotPcbFootprint,
        TRACK => Kot::KotPcbTrace,
        VIA => Kot::KotPcbVia,
        "kiapi.board.types.Arc" => Kot::KotPcbArc,
        "kiapi.board.types.BoardText" => Kot::KotPcbText,
        "kiapi.board.types.BoardTextBox" => Kot::KotPcbTextbox,
        "kiapi.board.types.BoardGraphicShape" => Kot::KotPcbShape,
        "kiapi.board.types.Zone" => Kot::KotPcbZone,
        other => panic!("no class for {other}"),
    }
}

fn answer(kicad: &mut Kicad, command: &prost_types::Any) -> Option<prost_types::Any> {
    let name = any_type_name(command)
        .rsplit('.')
        .next()
        .unwrap()
        .to_string();
    kicad.sent.push(name.clone());
    let bytes = command.value.as_slice();
    Some(match name.as_str() {
        "SaveDocumentToString" => {
            let text = kicad.texts[kicad.saves.min(kicad.texts.len() - 1)].clone();
            kicad.saves += 1;
            pack_any(
                &commands::SavedDocumentResponse {
                    document: commands::SaveDocumentToString::decode(bytes)
                        .unwrap()
                        .document,
                    contents: text,
                },
                "kiapi.common.commands.SavedDocumentResponse",
            )
        }
        "GetItems" => {
            let request = commands::GetItems::decode(bytes).unwrap();
            let mut items: Vec<_> = kicad
                .items
                .iter()
                .filter(|item| request.types.contains(&(class_of(item) as i32)))
                .cloned()
                .collect();
            if request.types.contains(&(Kot::KotPcbGroup as i32)) {
                items.extend(kicad.groups.iter().cloned());
            }
            pack_any(
                &commands::GetItemsResponse {
                    status: ItemRequestStatus::IrsOk as i32,
                    items,
                    ..Default::default()
                },
                "kiapi.common.commands.GetItemsResponse",
            )
        }
        "GetBoundingBox" => {
            let request = commands::GetBoundingBox::decode(bytes).unwrap();
            assert_eq!(request.mode, commands::BoundingBoxMode::BbmItemOnly as i32);
            let captured = commands::GetBoundingBoxResponse::decode(ITEM_BOXES).unwrap();
            let boxes = request
                .items
                .iter()
                .map(|id| {
                    if let Some([x, y, w, h]) = kicad.boxes.get(&id.value).copied() {
                        return Box2 {
                            position: Some(copperpour_ipc::builders::vec2(x, y)),
                            size: Some(copperpour_ipc::builders::vec2(w, h)),
                        };
                    }
                    let at = captured
                        .items
                        .iter()
                        .position(|held| held == id)
                        .unwrap_or_else(|| panic!("KiCad gave no box of {}", id.value));
                    captured.boxes[at]
                })
                .collect();
            pack_any(
                &commands::GetBoundingBoxResponse {
                    items: request.items,
                    boxes,
                },
                "kiapi.common.commands.GetBoundingBoxResponse",
            )
        }
        "GetBoardEnabledLayers" => prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.commands.BoardEnabledLayersResponse".into(),
            value: ENABLED_LAYERS.to_vec(),
        },
        _ => return None,
    })
}

struct Scene {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    kicad: Arc<Mutex<Kicad>>,
    _server: MockIpcServer,
    handler: McpHandler,
}

impl Scene {
    /// A KiCad that refuses to list generators, as KiCad 10.0.8 does.
    async fn new(kicad: Kicad) -> Self {
        Self::refusing(kicad, vec![Kot::KotPcbGenerator]).await
    }

    /// A KiCad that refuses to list each class of `refused`.
    async fn refusing(kicad: Kicad, refused: Vec<Kot>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pcb_item_transform_kicad10.kicad_pcb");
        std::fs::write(&path, BOARD).unwrap();
        let kicad = Arc::new(Mutex::new(kicad));
        let held = kicad.clone();
        let respond = move |command: &prost_types::Any| answer(&mut held.lock().unwrap(), command);
        let server = spawn_kicad_holding_board_refusing(&path, refused, respond);
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().into(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            _dir: dir,
            path,
            kicad,
            _server: server,
            handler,
        }
    }

    async fn call(&self, mut args: Value) -> (bool, Value) {
        args["board"] = json!(self.path);
        let response = self
            .handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 653,
            "method": "tools/call", "params": {"name": "query_pcb_items", "arguments": args}}))
            .await
            .unwrap();
        let result = response.result.unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        (
            result["isError"] == true,
            serde_json::from_str(text).unwrap_or_else(|_| json!({"message": text})),
        )
    }

    /// A query the board answers.
    async fn query(&self, args: Value) -> Value {
        let (error, body) = self.call(args).await;
        assert!(!error, "{body}");
        body
    }

    fn sent(&self) -> Vec<String> {
        self.kicad.lock().unwrap().sent.clone()
    }
}

fn region([x_min, y_min, x_max, y_max]: [f64; 4]) -> Value {
    json!({"x_min": x_min, "y_min": y_min, "x_max": x_max, "y_max": y_max})
}

fn uuids(body: &Value, key: &str) -> Vec<String> {
    body[key]
        .as_array()
        .unwrap_or_else(|| panic!("no {key} in {body}"))
        .iter()
        .map(|row| row["uuid"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_block_is_one_read_of_its_footprints_vias_and_tracks() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    assert_eq!(uuids(&body, "footprints"), [U1]);
    assert_eq!(body["footprints"][0]["reference"], "U1");
    assert_eq!(uuids(&body, "vias"), [U1_VIA]);
    assert_eq!(uuids(&body, "tracks"), [U1_TRACK]);
    assert_eq!(body["total"], 3);
    assert_eq!(body["shown"], 3);
    assert_eq!(body["truncated"], false);
    assert_eq!(body["crossing_count"], 0);
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["unavailable"], json!([]));
    assert_eq!(body["complete"], true);
    assert_eq!(body["source"], "ipc");
    // One tool call reads the board text, the five kinds in one request,
    // each of the other seven classes the bounds read lists, generators and
    // groups, every box in one request, and the board text again: 13
    // requests. The double refuses generators before they reach this record.
    let sent = scene.sent();
    let count = |name: &str| sent.iter().filter(|sent| *sent == name).count();
    assert_eq!(sent.len(), 12, "{sent:?}");
    assert_eq!(count("SaveDocumentToString"), 2, "{sent:?}");
    assert_eq!(count("GetItems"), 9, "{sent:?}");
    assert_eq!(count("GetBoundingBox"), 1, "{sent:?}");
    let bytes = serde_json::to_vec(&body).unwrap().len();
    eprintln!(
        "U1 block: {} KiCad requests, {bytes} response bytes",
        sent.len() + 1
    );
    assert!(bytes < 2_000, "{bytes} bytes: {body}");
}

#[tokio::test]
async fn contained_lists_what_lies_wholly_inside_and_counts_what_crosses_the_edge() {
    let scene = Scene::new(Kicad::board()).await;
    // U1's track and via lie within x 121.5 to 126 mm; KiCad's box of U1
    // reaches x 127.35 mm.
    let cut = region([121.5, 87.5, 126.0, 92.0]);
    let body = scene.query(json!({"region": cut})).await;
    assert_eq!(uuids(&body, "footprints"), Vec::<String>::new());
    assert_eq!(uuids(&body, "vias"), [U1_VIA]);
    assert_eq!(uuids(&body, "tracks"), [U1_TRACK]);
    assert_eq!(body["crossing_count"], 1);
    assert_eq!(body["footprints"].as_array().unwrap().len(), 0);
    assert!(body["vias"][0].get("relation").is_none(), "{body}");
    let body = scene
        .query(json!({"region": cut, "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [U1]);
    assert_eq!(body["footprints"][0]["relation"], "crossing");
    assert_eq!(body["vias"][0]["relation"], "inside");
    assert_eq!(body["tracks"][0]["relation"], "inside");
    assert_eq!(body["crossing_count"], 1);
    assert_eq!(body["total"], 3);
}

#[tokio::test]
async fn a_turned_footprint_is_held_by_kicads_box_of_it_turned() {
    let scene = Scene::new(Kicad::board()).await;
    // R2 is R1's footprint turned 23° about (100, 125) mm. KiCad's box of R1
    // at 0°, carried to R2's anchor, holds R2's anchor and would hold R2
    // unturned; KiCad's box of R2 reaches past it on every side.
    let unturned = region([98.775, 124.34, 101.225, 125.475]);
    let body = scene
        .query(json!({"region": unturned, "kinds": ["footprint"]}))
        .await;
    assert_eq!(uuids(&body, "footprints"), Vec::<String>::new());
    assert_eq!(body["crossing_count"], 1);
    let body = scene
        .query(json!({"region": unturned, "kinds": ["footprint"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [R2]);
    assert_eq!(body["footprints"][0]["relation"], "crossing");
    assert_eq!(body["footprints"][0]["rotation"], 23.0);
    let around = region([98.6, 124.0, 101.4, 126.0]);
    let body = scene
        .query(json!({"region": around, "kinds": ["footprint"]}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [R2]);
}

#[tokio::test]
async fn a_track_is_its_copper_with_its_width() {
    let scene = Scene::new(Kicad::board()).await;
    // inner_track runs from (100, 97) to (104, 97) mm, 0.2 mm wide. An edge
    // 0.05 mm off its centreline meets its copper; one 0.15 mm off does not.
    let near = region([101.0, 95.0, 103.0, 96.95]);
    let body = scene
        .query(json!({"region": near, "kinds": ["track"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK]);
    assert_eq!(body["tracks"][0]["relation"], "crossing");
    let clear = region([101.0, 95.0, 103.0, 96.85]);
    let body = scene
        .query(json!({"region": clear, "kinds": ["track"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    // Held whole with its round ends, 0.1 mm past each end, edges included.
    // outer_track leaves (104, 97) mm downward and crosses the edge.
    let whole = region([99.9, 96.9, 104.1, 97.1]);
    let body = scene
        .query(json!({"region": whole, "kinds": ["track"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK]);
    assert_eq!(body["crossing_count"], 1);
    let body = scene
        .query(json!({"region": whole, "kinds": ["track"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK, OUTER_TRACK]);
    // Its end at x 100 mm lies inside; its copper reaches x 99.9 mm.
    let short = region([99.95, 96.9, 104.1, 97.1]);
    let body = scene
        .query(json!({"region": short, "kinds": ["track"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    assert_eq!(body["crossing_count"], 2);
}

#[tokio::test]
async fn arcs_are_listed_and_no_longer_counted_as_not_covered() {
    let scene = Scene::new(Kicad::board()).await;
    // arc_r2_90 and arc_r4.5_135 lie in this region and nothing else does.
    let arcs = region([134.5, 94.5, 149.5, 102.0]);
    let body = scene.query(json!({"region": arcs})).await;
    assert_eq!(uuids(&body, "arcs"), [ARC_90, ARC_135]);
    assert_eq!(
        body["arcs"][0],
        json!({"uuid": ARC_90, "net": "ARCS", "layer": "F.Cu", "locked": false,
            "start": {"x": 137.0, "y": 95.0}, "mid": {"x": 136.414214, "y": 96.414214},
            "end": {"x": 135.0, "y": 97.0}})
    );
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["complete"], true);
    let body = scene
        .query(json!({"region": arcs, "kinds": ["arc"], "geometry": true}))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_90, ARC_135]);
    assert_eq!(body["arcs"][0]["width"], 0.25);
}

#[tokio::test]
async fn an_arc_is_its_copper_not_its_three_points_or_kicads_box() {
    let scene = Scene::new(Kicad::board()).await;
    let arcs = |r: [f64; 4], matching: &str| json!({"region": region(r), "kinds": ["arc"], "match": matching});
    // arc_r1.2_200 runs from -10° over 200° about (125, 137) mm, radius
    // 1.2 mm, 0.25 mm wide: its copper spans x 123.675 to 126.325 mm and
    // y 136.667 to 138.325 mm, past its three points at 0° and 180°. KiCad's
    // box of it spans (123.55, 136.542) to (126.45, 138.45) mm.
    // The box of its three points widened by half its width, as KiCad's
    // window selection holds it, lies inside; its copper does not.
    let points = [123.69, 136.6, 126.31, 138.4];
    let body = scene.query(arcs(points, "contained")).await;
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    assert_eq!(body["crossing_count"], 1);
    let body = scene.query(arcs(points, "intersecting")).await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
    assert_eq!(body["arcs"][0]["relation"], "crossing");
    assert_eq!(body["crossing_count"], 1);
    // Its copper fits 15 µm inside this region; KiCad's box overflows it.
    let copper = [123.66, 136.65, 126.34, 138.34];
    let body = scene.query(arcs(copper, "contained")).await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
    assert_eq!(body["crossing_count"], 0);
    // An edge 0.1 mm below its centreline at 90° meets its copper; one
    // 0.15 mm below meets only KiCad's box.
    let body = scene
        .query(arcs([124.0, 138.3, 126.0, 139.0], "intersecting"))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
    let body = scene
        .query(arcs([124.0, 138.35, 126.0, 139.0], "intersecting"))
        .await;
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    // Its centre lies inside the box of its copper but 1 mm from the copper.
    let body = scene
        .query(arcs([124.9, 136.9, 125.1, 137.1], "intersecting"))
        .await;
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    // Its chords are widened by their 100 nm chord error, so an edge 50 nm
    // past its copper at 90°, one of their points, still meets it.
    let body = scene
        .query(arcs([124.0, 138.32505, 126.0, 139.0], "intersecting"))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
}

/// Run only on a disposable copy of the fixture board open in pcbnew: it
/// moves the block this query lists around U1 and arc_r2_90 and arc_r4.5_135
/// with `transform_pcb_items`, compares the moved items with pcbnew's own
/// move in `oracle.json`, takes the move back with one KiCad undo, checks the
/// board text is as found, and never saves.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-core
/// --locked live_queried_arcs_move_with_their_block -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a disposable copy of the kinds board open in pcbnew and its API socket"]
async fn live_queried_arcs_move_with_their_block() {
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_TRANSFORM_FIXTURE")
            .expect("name a disposable copy of the kinds board, open in pcbnew"),
    );
    let address = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET");
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: address.clone(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    // The tool's answer, and whether it was an error.
    let call = |name: &str, mut args: Value| {
        args["board"] = json!(path);
        let message = json!({"jsonrpc": "2.0", "id": 1344, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let handler = &handler;
        async move {
            let result = handler
                .handle_message(message)
                .await
                .unwrap()
                .result
                .unwrap();
            let text = result["content"][0]["text"].as_str().unwrap();
            let body = serde_json::from_str(text).unwrap_or_else(|_| json!({"message": text}));
            (result["isError"] == true, body)
        }
    };
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/pcb_item_transform_kicad10/oracle.json"
    ))
    .unwrap();
    // Each listed item's points in nm, by UUID: a footprint's anchor, a
    // via's centre, a track's ends, an arc's start, mid and end.
    let points = |body: &Value| -> BTreeMap<String, Vec<[i64; 2]>> {
        let nm = |p: &Value| {
            let at = |axis: &str| (p[axis].as_f64().unwrap() * 1e6).round() as i64;
            [at("x"), at("y")]
        };
        let mut out = BTreeMap::new();
        for (key, fields) in [
            ("footprints", &[][..]),
            ("vias", &[][..]),
            ("tracks", &["start", "end"][..]),
            ("arcs", &["start", "mid", "end"][..]),
        ] {
            for row in body[key].as_array().unwrap() {
                let held = if fields.is_empty() {
                    vec![nm(row)]
                } else {
                    fields.iter().map(|at| nm(&row[*at])).collect()
                };
                out.insert(row["uuid"].as_str().unwrap().to_string(), held);
            }
        }
        out
    };
    let pcbnew = |case: &str, ids: &[String]| -> BTreeMap<String, Vec<[i64; 2]>> {
        let nm = |p: &Value| [p[0].as_i64().unwrap(), p[1].as_i64().unwrap()];
        ids.iter()
            .map(|id| {
                let item = &oracle["cases"][case][id];
                let held = match item["kind"].as_str().unwrap() {
                    "footprint" | "via" => vec![nm(&item["at"])],
                    "track" => vec![nm(&item["start"]), nm(&item["end"])],
                    _ => vec![nm(&item["start"]), nm(&item["mid"]), nm(&item["end"])],
                };
                (id.clone(), held)
            })
            .collect()
    };
    let [x0, y0, x1, y1] = [121.0, 87.5, 149.5, 102.0];
    let (error, found) = call(
        "query_pcb_items",
        json!({"region": region([x0, y0, x1, y1])}),
    )
    .await;
    assert!(!error, "{found}");
    assert_eq!(uuids(&found, "footprints"), [U1]);
    assert_eq!(uuids(&found, "vias"), [U1_VIA]);
    assert_eq!(uuids(&found, "tracks"), [U1_TRACK]);
    assert_eq!(uuids(&found, "arcs"), [ARC_90, ARC_135]);
    assert_eq!(
        (&found["complete"], &found["truncated"]),
        (&json!(true), &json!(false))
    );
    let ids: Vec<String> = points(&found).into_keys().collect();
    assert_eq!(points(&found), pcbnew("held", &ids));
    let (x, y) = (
        oracle["offset_nm"][0].as_i64().unwrap(),
        oracle["offset_nm"][1].as_i64().unwrap(),
    );
    let (dx, dy) = (nm_to_mm(x), nm_to_mm(y));
    let args = json!({"uuids": ids, "offset": {"x": dx, "y": dy}});
    let (error, plan) = call("transform_pcb_items", args.clone()).await;
    assert!(!error, "{plan}");
    let connections = plan["boundary_connections"].as_array().unwrap();
    for arc in [ARC_90, ARC_135] {
        assert!(!json!(connections).to_string().contains(arc), "{plan}");
    }
    let mut apply = args;
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, applied) = call("transform_pcb_items", apply).await;
    assert!(!error, "{applied}");
    let moved_region = region([x0 + dx, y0 + dy, x1 + dx, y1 + dy]);
    let moved = call("query_pcb_items", json!({"region": moved_region})).await;
    KiCadIpcClient::new(address)
        .run_action("common.Interactive.undo")
        .unwrap();
    let (error, undone) = call(
        "query_pcb_items",
        json!({"region": region([x0, y0, x1, y1])}),
    )
    .await;
    assert!(!error, "{undone}");
    let (error, moved) = moved;
    assert!(!error, "{moved}");
    assert_eq!(points(&moved), pcbnew("offset", &ids));
    assert_eq!(undone["revision"], found["revision"]);
}

#[tokio::test]
async fn a_via_is_the_disc_of_its_largest_pad() {
    let scene = Scene::new(Kicad::board()).await;
    // R1_pad1_via is 0.6 mm at (92.675, 90) mm. A corner 0.225 mm right of
    // its centre and 0.21 mm below lies 0.308 mm off: the box of its pad
    // meets that region, the pad does not. At 0.175 and 0.15 mm, 0.230 mm
    // off, the pad meets it.
    let off = region([92.9, 90.21, 94.0, 91.0]);
    let body = scene
        .query(json!({"region": off, "kinds": ["via"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "vias"), Vec::<String>::new());
    let on = region([92.85, 90.15, 94.0, 91.0]);
    let body = scene
        .query(json!({"region": on, "kinds": ["via"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "vias"), [R1_VIA]);
    assert_eq!(body["vias"][0]["relation"], "crossing");
    let pad = region([92.375, 89.7, 92.975, 90.3]);
    let body = scene.query(json!({"region": pad, "kinds": ["via"]})).await;
    assert_eq!(uuids(&body, "vias"), [R1_VIA]);
    // Its pad reaches x 92.975 mm: a region from there touches it from
    // outside and meets it; one from 92.976 mm does not.
    let touching = region([92.975, 89.0, 94.0, 91.0]);
    let body = scene
        .query(json!({"region": touching, "kinds": ["via"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "vias"), [R1_VIA]);
    assert_eq!(body["vias"][0]["relation"], "crossing");
    let apart = region([92.976, 89.0, 94.0, 91.0]);
    let body = scene
        .query(json!({"region": apart, "kinds": ["via"], "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "vias"), Vec::<String>::new());
}

#[tokio::test]
async fn filters_intersect_and_a_via_matches_each_layer_it_spans() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([80.0, 80.0, 162.0, 142.0]);
    // A footprint has no net, so a net filter leaves footprints out.
    let body = scene
        .query(json!({"region": board, "nets": ["R1_PAD1"]}))
        .await;
    assert_eq!(uuids(&body, "footprints"), Vec::<String>::new());
    assert_eq!(uuids(&body, "vias"), [R1_VIA]);
    assert_eq!(uuids(&body, "tracks"), [R1_TRACK]);
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    let body = scene
        .query(json!({"region": board, "nets": ["ARCS"]}))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200, ARC_90, ARC_135]);
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    // Vias, tracks and arcs have no reference.
    let body = scene
        .query(json!({"region": board, "references": ["R2"]}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [R2]);
    assert_eq!(uuids(&body, "vias"), Vec::<String>::new());
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    // Every via is a through via from F.Cu to B.Cu; every track, arc and
    // footprint is on F.Cu.
    let body = scene
        .query(json!({"region": board, "layers": ["B.Cu"]}))
        .await;
    assert_eq!(uuids(&body, "vias"), VIAS);
    assert_eq!(uuids(&body, "footprints"), Vec::<String>::new());
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    let body = scene
        .query(json!({"region": board, "layers": ["F.Cu"], "kinds": ["track"], "nets": ["NESTED"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK, OUTER_TRACK]);
    assert_eq!(uuids(&body, "vias"), Vec::<String>::new());
    assert_eq!(uuids(&body, "arcs"), Vec::<String>::new());
    let body = scene
        .query(json!({"region": board, "layers": ["F.Cu"], "kinds": ["arc"]}))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200, ARC_90, ARC_135]);
}

#[tokio::test]
async fn a_via_matches_the_first_and_last_layer_of_its_drill_span() {
    // Two blind vias the test adds, which KiCad never saw: one from F.Cu to
    // In1.Cu, one from In1.Cu to B.Cu.
    let mut kicad = Kicad::board();
    let at = kicad
        .items
        .iter()
        .position(|any| any_type_name(any) == VIA)
        .unwrap();
    let through = Via::decode(kicad.items[at].value.as_slice()).unwrap();
    let blind = |id: &str, start: BoardLayer, end: BoardLayer| {
        let mut via = through.clone();
        via.id = Some(Kiid { value: id.into() });
        let drill = via.pad_stack.as_mut().unwrap().drill.as_mut().unwrap();
        drill.start_layer = start as i32;
        drill.end_layer = end as i32;
        pack_any(&via, VIA)
    };
    let top = "00000000-0000-0000-0000-000000000001";
    let bottom = "00000000-0000-0000-0000-000000000002";
    kicad
        .items
        .push(blind(top, BoardLayer::BlFCu, BoardLayer::BlIn1Cu));
    kicad
        .items
        .push(blind(bottom, BoardLayer::BlIn1Cu, BoardLayer::BlBCu));
    let scene = Scene::new(kicad).await;
    let board = region([80.0, 80.0, 162.0, 142.0]);
    let on = |layer: &str| json!({"region": board, "kinds": ["via"], "layers": [layer]});
    let mut vias: Vec<&str> = VIAS.to_vec();
    vias.insert(0, top);
    assert_eq!(uuids(&scene.query(on("F.Cu")).await, "vias"), vias);
    vias[0] = bottom;
    assert_eq!(uuids(&scene.query(on("B.Cu")).await, "vias"), vias);
}

#[tokio::test]
async fn a_layer_that_is_not_a_copper_layer_of_the_board_is_refused() {
    let scene = Scene::new(Kicad::board()).await;
    // The board has two copper layers, F.Cu and B.Cu.
    for (layers, layer) in [
        (["F.Cu", "In1.Cu"], "In1.Cu"),
        (["F.SilkS", "B.Cu"], "F.SilkS"),
    ] {
        let index = layers.iter().position(|named| *named == layer).unwrap();
        let (error, body) = scene
            .call(json!({"region": region(U1_BLOCK), "layers": layers}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], format!("layers[{index}]"), "{body}");
        assert!(
            body["message"].as_str().unwrap().contains(&format!(
                "no copper layer {layer}: its copper layers are F.Cu, B.Cu"
            )),
            "{body}"
        );
    }
}

#[tokio::test]
async fn rows_come_footprints_by_reference_then_vias_tracks_arcs_and_zones() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([80.0, 80.0, 162.0, 142.0]);
    // U1's UUID comes before R2's; its reference after.
    let body = scene
        .query(json!({"region": board, "match": "intersecting"}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [R1, R2, U1]);
    assert_eq!(uuids(&body, "vias"), VIAS);
    assert_eq!(uuids(&body, "arcs"), [ARC_200, ARC_90, ARC_135]);
    // Rule areas are zones, in the same order.
    assert_eq!(
        uuids(&body, "zones"),
        [
            ZONE_TWO_LAYERS,
            ZONE_GND,
            ZONE_LOCKED,
            RULE_AREA_LOCKED,
            RULE_AREA,
            ZONE_GROUPED
        ]
    );
    let body = scene
        .query(json!({"region": board, "match": "intersecting", "limit": 4}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [R1, R2, U1]);
    assert_eq!(uuids(&body, "vias"), VIAS[..1]);
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    assert_eq!((&body["shown"], &body["total"]), (&json!(4), &json!(29)));
    // The U1 block and arc_r2_90 and arc_r4.5_135, whole; a limit cuts the
    // arcs first.
    let block = region([121.0, 87.5, 149.5, 102.0]);
    let body = scene.query(json!({"region": block})).await;
    assert_eq!(uuids(&body, "arcs"), [ARC_90, ARC_135]);
    assert_eq!(body["complete"], true, "{body}");
    let body = scene.query(json!({"region": block, "limit": 4})).await;
    assert_eq!(uuids(&body, "footprints"), [U1]);
    assert_eq!(uuids(&body, "vias"), [U1_VIA]);
    assert_eq!(uuids(&body, "tracks"), [U1_TRACK]);
    assert_eq!(uuids(&body, "arcs"), [ARC_90]);
    assert_eq!(body["truncated"], true);
    assert_eq!(body["complete"], false);
}

#[tokio::test]
async fn rows_carry_each_items_lock() {
    let scene = Scene::new(Kicad::board()).await;
    // locked_track runs from (112, 92) to (116, 92) mm to the locked via.
    let body = scene
        .query(json!({"region": region([111.0, 91.0, 117.0, 93.0]), "kinds": ["via", "track"]}))
        .await;
    assert_eq!(uuids(&body, "vias"), [LOCKED_VIA]);
    assert_eq!(uuids(&body, "tracks"), [LOCKED_TRACK]);
    assert_eq!(body["vias"][0]["locked"], true);
    assert_eq!(body["tracks"][0]["locked"], true);
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    for key in ["footprints", "vias", "tracks"] {
        assert_eq!(body[key][0]["locked"], false, "{body}");
    }
}

#[tokio::test]
async fn a_cut_list_says_so_and_is_never_complete() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region([80.0, 80.0, 162.0, 142.0]), "kinds": ["via"], "limit": 2}))
        .await;
    assert_eq!(uuids(&body, "vias"), VIAS[..2]);
    assert_eq!(body["total"], 8);
    assert_eq!(body["shown"], 2);
    assert_eq!(body["truncated"], true);
    assert_eq!(body["complete"], false);
    // The U1 block, whole and unfiltered, cut.
    let body = scene
        .query(json!({"region": region(U1_BLOCK), "limit": 2}))
        .await;
    assert_eq!(uuids(&body, "footprints"), [U1]);
    assert_eq!(uuids(&body, "vias"), [U1_VIA]);
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["truncated"], true);
    assert_eq!(body["complete"], false);
}

#[tokio::test]
async fn other_items_are_counted_by_their_box_and_make_the_answer_incomplete() {
    let scene = Scene::new(Kicad::board()).await;
    // KiCad's box of text_centred, (85.92, 99.15) to (94.08, 100.85) mm, lies
    // inside; text_left_30's reaches y 104.73 mm, and the Edge.Cuts
    // rectangle's holds the whole board.
    let texts = region([85.5, 99.0, 94.5, 101.0]);
    let body = scene.query(json!({"region": texts})).await;
    assert_eq!(body["not_covered"], json!({"text": 1}));
    assert_eq!(body["complete"], false);
    assert_eq!(body["total"], 0);
    let body = scene
        .query(json!({"region": texts, "match": "intersecting"}))
        .await;
    assert_eq!(body["not_covered"], json!({"shapes": 1, "text": 2}));
    // Around the U1 block, the outline's box is counted only under
    // intersecting.
    let body = scene
        .query(json!({"region": region(U1_BLOCK), "match": "intersecting"}))
        .await;
    assert_eq!(body["not_covered"], json!({"shapes": 1}));
    assert_eq!(body["complete"], false);
    assert_eq!(body["total"], 3);
}

#[tokio::test]
async fn a_group_counts_once_its_box_meets_the_region_under_either_match() {
    let scene = Scene::new(Kicad::board()).await;
    // flat_track and flat_via, the group FLAT_VIA_TRACK's members, lie
    // wholly inside; KiCad's box of the group, their union and 0.25 mm,
    // reaches x 99.65 mm.
    let flat = region([99.8, 91.6, 104.4, 92.4]);
    let body = scene.query(json!({"region": flat})).await;
    assert_eq!(uuids(&body, "tracks"), [FLAT_TRACK]);
    assert_eq!(uuids(&body, "vias"), [FLAT_VIA]);
    assert_eq!(body["not_covered"], json!({"groups": 1}));
    assert_eq!(body["complete"], false);
    let body = scene
        .query(json!({"region": flat, "match": "intersecting"}))
        .await;
    assert_eq!(body["not_covered"]["groups"], 1, "{body}");
}

#[tokio::test]
async fn naming_the_kinds_reads_no_other_class_and_a_filter_is_never_complete() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region(U1_BLOCK), "kinds": ["footprint", "via", "track"]}))
        .await;
    assert_eq!(body["not_covered"], Value::Null);
    assert_eq!(body["unavailable"], Value::Null);
    assert_eq!(body["complete"], false);
    assert_eq!(
        scene.sent(),
        [
            "SaveDocumentToString",
            "GetItems",
            "GetBoundingBox",
            "SaveDocumentToString"
        ]
    );
    // U1's track and via are on net U1_PAD1; U1 itself has no net.
    for filter in [
        json!({"nets": ["U1_PAD1"]}),
        json!({"layers": ["F.Cu"]}),
        json!({"references": ["U1"]}),
    ] {
        let mut args = filter.clone();
        args["region"] = region(U1_BLOCK);
        let body = scene.query(args).await;
        assert_eq!(body["not_covered"], json!({}), "{filter}: {body}");
        assert_eq!(body["complete"], false, "{filter}: {body}");
    }
}

#[tokio::test]
async fn a_class_kicad_will_not_list_is_named_and_the_answer_incomplete() {
    // KiCad before 10.0.7 declines tables too.
    let scene = Scene::refusing(Kicad::board(), vec![Kot::KotPcbGenerator, Kot::KotPcbTable]).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    let unavailable = body["unavailable"].as_array().unwrap();
    assert_eq!(unavailable.len(), 1, "{body}");
    assert_eq!(unavailable[0]["class"], "tables");
    assert_eq!(unavailable[0]["reason"], "refused");
    assert_eq!(body["complete"], false);
    assert_eq!(uuids(&body, "footprints"), [U1]);
}

/// A tuning pattern's block in the board text. The fixture board holds none:
/// pcbnew's Python cannot make one. The query reads only that one is there.
const TUNING_PATTERN: &str = "\t(generated\n\t\t(uuid \"65300000-0000-4000-8000-000000000001\")\n\
                              \t\t(type tuning_pattern)\n\t\t(members \"39d2a434-b469-4cbd-baef-4d738c430b87\")\n\t)\n";

#[tokio::test]
async fn generators_kicad_will_not_list_are_unavailable_only_where_the_board_has_one() {
    // KiCad declines generators on every board; without a generated block
    // in its text, the board has none.
    let scene = Scene::new(Kicad::board()).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    assert_eq!(body["unavailable"], json!([]));
    assert_eq!(body["complete"], true);
    let mut kicad = Kicad::board();
    let text = BOARD.trim_end().strip_suffix(')').unwrap();
    kicad.texts = vec![format!("{text}{TUNING_PATTERN})\n")];
    let scene = Scene::new(kicad).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    let unavailable = body["unavailable"].as_array().unwrap();
    assert_eq!(unavailable.len(), 1, "{body}");
    assert_eq!(unavailable[0]["class"], "generators");
    assert_eq!(body["complete"], false);
}

#[tokio::test]
async fn a_board_that_changes_while_it_is_read_is_refused() {
    let mut kicad = Kicad::board();
    kicad.texts.push(format!("{BOARD}\n"));
    let scene = Scene::new(kicad).await;
    let (error, body) = scene.call(json!({"region": region(U1_BLOCK)})).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(
        body["error"]["paths"],
        json!([scene.path.display().to_string()]),
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("changed while its items were read; nothing was listed"),
        "{body}"
    );
}

/// Each refusal, served with capture on and an isolated report store, keeps
/// its kind and adds no report: an argument refused before KiCad is asked, a
/// layer the board does not have, and a board that changes while it is read.
#[cfg(feature = "issue-reporting")]
#[tokio::test]
async fn refusals_add_no_issue_report() {
    let mut changing = Kicad::board();
    changing.texts.push(format!("{BOARD}\n"));
    for (kicad, args, kind, says) in [
        (
            Kicad::board(),
            json!({"region": region([10.0, 0.0, 5.0, 1.0])}),
            "invalid_argument",
            "Argument 'region' is invalid: x_min must be less than x_max",
        ),
        (
            Kicad::board(),
            json!({"region": region(U1_BLOCK), "layers": ["In1.Cu"]}),
            "invalid_argument",
            "the board has no copper layer In1.Cu: its copper layers are F.Cu, B.Cu",
        ),
        (
            Kicad::board(),
            json!({"region": region(U1_BLOCK), "kinds": ["pad"]}),
            "invalid_argument",
            "\"pad\" is not one of \"footprint\", \"via\" or 3 other candidates",
        ),
        (
            changing,
            json!({"region": region(U1_BLOCK)}),
            "conflict",
            "changed while its items were read; nothing was listed",
        ),
    ] {
        let scene = Scene::new(kicad).await;
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&scene.handler);
        let (error, body) = scene.call(args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(body["message"].as_str().unwrap().contains(says), "{body}");
        assert!(reporter.list_pending().is_empty(), "{body}");
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0, "{body}");
    }
}

#[tokio::test]
async fn the_same_query_gives_the_same_answer_and_only_reads() {
    let scene = Scene::new(Kicad::board()).await;
    let args = json!({"region": region([80.0, 80.0, 162.0, 142.0]), "match": "intersecting"});
    let first = scene.query(args.clone()).await;
    let second = scene.query(args).await;
    assert_eq!(first, second);
    assert_eq!(first["total"], 3 + 8 + 9 + 3 + 4 + 2);
    let sent = scene.sent();
    assert!(
        sent.iter().all(
            |name| ["SaveDocumentToString", "GetItems", "GetBoundingBox"].contains(&name.as_str())
        ),
        "{sent:?}"
    );
    // The revision `list_zones` gives the same board text.
    let mut digest = Sha256::new();
    digest.update(b"ipc\0");
    digest.update(
        scene
            .path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .as_bytes(),
    );
    digest.update([0]);
    digest.update(BOARD.as_bytes());
    assert_eq!(
        first["revision"],
        format!("sha256:{}", crate::hex::encode_hex(&digest.finalize()))
    );
}

#[tokio::test]
async fn geometry_adds_each_items_shape() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    assert!(body["footprints"][0].get("box").is_none(), "{body}");
    assert!(body["vias"][0].get("diameter").is_none(), "{body}");
    assert!(body["tracks"][0].get("width").is_none(), "{body}");
    // A track's ends are on every row.
    assert_eq!(body["tracks"][0]["start"], json!({"x": 123.5, "y": 89.0}));
    assert_eq!(body["tracks"][0]["end"], json!({"x": 122.0, "y": 89.0}));
    let body = scene
        .query(json!({"region": region(U1_BLOCK), "geometry": true}))
        .await;
    assert_eq!(
        body["footprints"][0]["box"],
        json!({"x_min": 122.65, "y_min": 88.04, "x_max": 127.35, "y_max": 91.65})
    );
    let via = &body["vias"][0];
    assert_eq!(
        (
            &via["diameter"],
            &via["drill"],
            &via["start_layer"],
            &via["end_layer"]
        ),
        (&json!(0.6), &json!(0.3), &json!("F.Cu"), &json!("B.Cu"))
    );
    let track = &body["tracks"][0];
    assert_eq!(track["start"], json!({"x": 123.5, "y": 89.0}));
    assert_eq!(track["end"], json!({"x": 122.0, "y": 89.0}));
    assert_eq!(track["width"], 0.2);
}

#[tokio::test]
async fn a_shown_reference_another_footprint_holds_is_named() {
    let mut kicad = Kicad::board();
    let at = kicad
        .items
        .iter()
        .position(|any| item_id(any) == R1)
        .unwrap();
    let r1 = FootprintInstance::decode(kicad.items[at].value.as_slice()).unwrap();
    // Copies of R1 the test adds, which KiCad never saw, each 20 mm right of
    // the last; KiCad's box of R1 moves with each.
    let mut copy = |id: &str, steps: f64, reference: &str| {
        let mut footprint = r1.clone();
        footprint.id = Some(Kiid { value: id.into() });
        let position = footprint.position.as_mut().unwrap();
        position.x_nm += (steps * 20_000_000.0) as i64;
        let text = footprint.reference_field.as_mut().unwrap().text.as_mut();
        text.unwrap().text.as_mut().unwrap().text = reference.into();
        kicad.items.push(pack_any(&footprint, FOOTPRINT));
        kicad
            .boxes
            .insert(id.into(), [93.775 + steps * 20.0, 89.34, 2.45, 1.135]);
    };
    let twin = "00000000-0000-0000-0000-000000000653";
    copy(twin, 1.0, "R1");
    let blank = [
        "00000000-0000-0000-0000-000000000001",
        "00000000-0000-0000-0000-000000000002",
    ];
    copy(blank[0], 2.0, "");
    copy(blank[1], 2.0, "");
    let scene = Scene::new(kicad).await;
    let footprints =
        |x: f64| json!({"region": region([x, 89.0, x + 4.0, 91.0]), "kinds": ["footprint"]});
    // R1 alone, with its twin 20 mm away.
    let body = scene.query(footprints(93.0)).await;
    assert_eq!(uuids(&body, "footprints"), [R1]);
    assert_eq!(body["duplicate_references"], json!(["R1"]));
    let mut both = footprints(93.0);
    both["region"]["x_max"] = json!(117.0);
    let body = scene.query(both.clone()).await;
    assert_eq!(uuids(&body, "footprints"), [twin, R1]);
    assert_eq!(body["duplicate_references"], json!(["R1"]));
    // Named only when shown.
    both["limit"] = json!(0);
    let body = scene.query(both).await;
    assert_eq!(body["total"], 2);
    assert_eq!(body["duplicate_references"], json!([]));
    // An empty reference names nothing.
    let body = scene.query(footprints(133.0)).await;
    assert_eq!(uuids(&body, "footprints"), blank);
    assert_eq!(body["duplicate_references"], json!([]));
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    assert_eq!(body["duplicate_references"], json!([]));
}

fn item_id(any: &prost_types::Any) -> String {
    FootprintInstance::decode(any.value.as_slice())
        .ok()
        .filter(|_| any_type_name(any) == FOOTPRINT)
        .and_then(|footprint| footprint.id)
        .map(|id| id.value)
        .unwrap_or_default()
}

#[tokio::test]
async fn arguments_the_board_cannot_answer_refuse_before_kicad_is_asked() {
    let scene = Scene::new(Kicad::board()).await;
    for (args, field) in [
        (json!({"region": region([10.0, 0.0, 5.0, 1.0])}), "region"),
        (json!({"region": region([0.0, 1.0, 5.0, 1.0])}), "region"),
        (
            json!({"region": region([0.0, 0.0, 3000.0, 1.0])}),
            "region.x_max",
        ),
        (
            json!({"region": region([0.0, 0.0, 1.0, 1.0]), "layers": ["F.Cuu"]}),
            "layers[0]",
        ),
    ] {
        let (error, body) = scene.call(args.clone()).await;
        assert!(error, "{args}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{args}: {body}");
        assert_eq!(body["error"]["field"], field, "{args}: {body}");
    }
    assert!(scene.sent().is_empty(), "{:?}", scene.sent());
}

#[test]
fn the_handler_checks_the_argument_rules_the_schema_states() {
    let at = region([0.0, 0.0, 1.0, 1.0]);
    for (args, field) in [
        (json!({}), "region"),
        (
            json!({"region": {"x_min": 0, "y_min": 0, "x_max": 1}}),
            "region.y_max",
        ),
        (
            json!({"region": {"x_min": "0", "y_min": 0, "x_max": 1, "y_max": 1}}),
            "region.x_min",
        ),
        (json!({"region": at, "match": "near"}), "match"),
        (json!({"region": at, "kinds": ["pad"]}), "kinds[0]"),
        (json!({"region": at, "kinds": "via"}), "kinds"),
        (json!({"region": at, "nets": [1]}), "nets[0]"),
        (json!({"region": at, "references": [null]}), "references[0]"),
        (json!({"region": at, "geometry": "yes"}), "geometry"),
        (json!({"region": at, "limit": -1}), "limit"),
        // The schema refuses a null for each typed argument; so does the handler.
        (json!({"region": at, "match": null}), "match"),
        (json!({"region": at, "kinds": null}), "kinds"),
        (json!({"region": at, "nets": null}), "nets"),
        (json!({"region": at, "layers": null}), "layers"),
        (json!({"region": at, "references": null}), "references"),
        (json!({"region": at, "geometry": null}), "geometry"),
        (json!({"region": at, "limit": null}), "limit"),
    ] {
        let Err(result) = parse(&args) else {
            panic!("{args} parsed")
        };
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("text")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["field"], field, "{args}: {body}");
    }
}

/// The zones of the transform board's capture, by UUID.
fn zone(kicad: &Kicad, id: &str) -> Zone {
    kicad
        .items
        .iter()
        .filter(|any| any_type_name(any) == ZONE)
        .map(|any| Zone::decode(any.value.as_slice()).unwrap())
        .find(|zone| zone.id.as_ref().is_some_and(|zone| zone.value == id))
        .unwrap_or_else(|| panic!("no zone {id}"))
}

/// Query zones only, of a region and a match.
async fn zones_in(scene: &Scene, area: [f64; 4], matching: &str) -> Value {
    scene
        .query(json!({"region": region(area), "match": matching, "kinds": ["zone"]}))
        .await
}

#[tokio::test]
async fn zones_are_listed_by_uuid_with_their_kind_and_rows() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region([110.0, 108.0, 148.0, 136.0]), "kinds": ["zone"]}))
        .await;
    assert_eq!(
        uuids(&body, "zones"),
        [
            ZONE_TWO_LAYERS,
            ZONE_GND,
            ZONE_LOCKED,
            RULE_AREA_LOCKED,
            RULE_AREA,
            ZONE_GROUPED
        ]
    );
    assert_eq!(body["total"], 6);
    assert_eq!(body["crossing_count"], 0);
    assert_eq!(
        body["zones"][1],
        json!({"uuid": ZONE_GND, "kind": "copper", "name": "ZONE_GND", "net": "GND",
            "layers": ["F.Cu"], "locked": false})
    );
    assert_eq!(body["zones"][0]["layers"], json!(["F.Cu", "B.Cu"]));
    // KiCad's message carries no zone's lock; the board text does.
    assert_eq!(body["zones"][2]["locked"], true);
    assert_eq!(body["zones"][5]["locked"], false);
    // A rule area is a zone of its own kind, and has no net.
    assert_eq!(
        body["zones"][4],
        json!({"uuid": RULE_AREA, "kind": "rule_area", "name": "RULE_AREA",
            "layers": ["F.Cu", "B.Cu"], "locked": false})
    );
    assert_eq!(body["zones"][3]["locked"], true);
}

#[tokio::test]
async fn a_zone_is_its_outline_less_its_cutouts() {
    let scene = Scene::new(Kicad::board()).await;
    // zone_gnd: outline (112, 110) to (128, 124) mm, cutout (118, 115) to
    // (122, 119) mm.
    for (area, listed, why) in [
        (
            [119.0, 116.0, 121.0, 118.0],
            false,
            "wholly inside the cutout",
        ),
        (
            [118.0, 116.0, 119.0, 118.0],
            true,
            "inside the cutout, touching its closing edge",
        ),
        (
            [113.0, 116.0, 114.0, 117.0],
            true,
            "in the copper left of the cutout, clear of every edge",
        ),
        // The outline's closing edge, x = 112 mm from (112, 124) to (112, 110),
        // crosses this region with no vertex in it. KiCad's chain joins the last
        // vertex of the outline to the cutout's first, not to the outline's own
        // first (`ZONE::HitTest`, `pcbnew/zone.cpp:860-874`), so it tests no
        // closing edge and takes no zone for this region.
        (
            [111.0, 113.0, 113.0, 114.0],
            true,
            "across the outline's closing edge alone",
        ),
        // A straight edge of a ring with no arc is not widened.
        (
            [110.0, 115.0, 111.99995, 116.0],
            false,
            "50 nm outside a straight edge",
        ),
        (
            [116.0, 114.0, 124.0, 120.0],
            true,
            "around the cutout, in the copper",
        ),
        ([126.0, 122.0, 130.0, 126.0], true, "across the outline"),
        (
            [128.0, 112.0, 130.0, 114.0],
            true,
            "touching the outline from outside",
        ),
        ([129.0, 100.0, 131.0, 101.0], false, "clear of it"),
        ([111.0, 109.0, 129.0, 125.0], true, "around the whole zone"),
    ] {
        let body = zones_in(&scene, area, "intersecting").await;
        let found = uuids(&body, "zones");
        assert_eq!(
            found.iter().any(|id| id == ZONE_GND),
            listed,
            "{why}: {body}"
        );
    }
    // Inside is the whole outline in the region; each other meeting is a
    // crossing, listed under intersecting only.
    let body = zones_in(&scene, [110.0, 108.0, 130.0, 126.0], "intersecting").await;
    assert_eq!(body["zones"][0]["relation"], "inside");
    assert_eq!(body["crossing_count"], 0);
    let body = zones_in(&scene, [110.0, 108.0, 130.0, 126.0], "contained").await;
    assert_eq!(uuids(&body, "zones"), [ZONE_GND]);
    let body = zones_in(&scene, [110.0, 108.0, 127.9, 126.0], "contained").await;
    assert_eq!(uuids(&body, "zones"), Vec::<String>::new());
    let body = zones_in(&scene, [126.0, 122.0, 130.0, 126.0], "intersecting").await;
    assert_eq!(body["zones"][0]["relation"], "crossing");
    assert_eq!(body["crossing_count"], 1);
}

/// A region wholly inside a zone's copper, clear of every edge. Under
/// `contained` the pour is not inside it: it is not listed, and counts in
/// `crossing_count`. KiCad's crossing selection (`ZONE::HitTest`,
/// `pcbnew/zone.cpp:860-874`, at 10.0.8) walks a chain of vertices and tests
/// each against the rectangle with the segment to the next, never the zone's
/// interior, so it selects no zone for such a rectangle; the zone's area
/// meets the region, so Copperpour lists it under `intersecting`.
#[tokio::test]
async fn a_region_wholly_inside_a_zones_copper_is_a_crossing_listed_only_when_intersecting() {
    let scene = Scene::new(Kicad::board()).await;
    let area = [113.0, 120.0, 115.0, 122.0];
    let body = zones_in(&scene, area, "contained").await;
    assert_eq!(uuids(&body, "zones"), Vec::<String>::new());
    assert_eq!(body["total"], 0);
    assert_eq!(body["crossing_count"], 1);
    let body = zones_in(&scene, area, "intersecting").await;
    assert_eq!(uuids(&body, "zones"), [ZONE_GND]);
    assert_eq!(body["zones"][0]["relation"], "crossing");
    assert_eq!(body["crossing_count"], 1);
}

#[tokio::test]
async fn the_cached_fill_is_never_the_extent() {
    let scene = Scene::new(Kicad::board()).await;
    // zone_gnd's fill has a void of about 0.7 mm radius round zone_signal_via
    // at (114, 112) mm. The outline has none there.
    let body = scene
        .query(json!({"region": region([113.8, 111.8, 114.2, 112.2]),
            "match": "intersecting", "kinds": ["zone", "via"]}))
        .await;
    assert_eq!(uuids(&body, "zones"), [ZONE_GND]);
    assert_eq!(
        uuids(&body, "vias"),
        ["396ccf33-8665-426c-aba1-4d97b1a40401"]
    );
}

/// The zones of the whole board, with a filter.
async fn filtered_zones(scene: &Scene, filter: Value) -> Value {
    let mut args = json!({"region": region([80.0, 80.0, 162.0, 142.0]),
        "kinds": ["zone"]});
    for (key, value) in filter.as_object().unwrap() {
        args[key] = value.clone();
    }
    scene.query(args).await
}

/// `nets` selects copper by its net, `""` for copper on none. A rule area and a
/// graphical zone are not copper, so each is left out of every filter, though
/// KiCad gives the captured graphical zone the unconnected net. The captured
/// copper zone on no net is what `[""]` selects.
#[tokio::test]
async fn nets_match_a_copper_zones_net_and_leave_rule_areas_and_graphical_zones_out() {
    let no_net = "6c1aa521-193e-40fe-925b-be5e40246a12";
    let mut kicad = Kicad::board();
    for capture in [GRAPHICAL_ZONE, COPPER_ZONE_NO_NET] {
        kicad
            .items
            .extend(commands::GetItemsResponse::decode(capture).unwrap().items);
    }
    let scene = Scene::new(kicad).await;
    let body = filtered_zones(&scene, json!({"nets": ["GND"]})).await;
    assert_eq!(
        uuids(&body, "zones"),
        [ZONE_TWO_LAYERS, ZONE_GND, ZONE_LOCKED, ZONE_GROUPED]
    );
    let body = filtered_zones(&scene, json!({"nets": ["ZONE_SIGNAL"]})).await;
    assert_eq!(body["total"], 0);
    // The rule areas and the graphical zone are not matched by the empty name.
    let body = filtered_zones(&scene, json!({"nets": [""]})).await;
    assert_eq!(uuids(&body, "zones"), [no_net], "{body}");
    assert_eq!(body["zones"][0]["net"], "");
}

#[tokio::test]
async fn layers_match_any_layer_of_a_zone_or_rule_area() {
    let scene = Scene::new(Kicad::board()).await;
    let body = filtered_zones(&scene, json!({"layers": ["B.Cu"]})).await;
    // A rule area on both copper layers matches each.
    assert_eq!(
        uuids(&body, "zones"),
        [
            ZONE_TWO_LAYERS,
            ZONE_LOCKED,
            RULE_AREA_LOCKED,
            RULE_AREA,
            ZONE_GROUPED
        ]
    );
    let body = filtered_zones(&scene, json!({"layers": ["F.Cu"]})).await;
    assert_eq!(
        uuids(&body, "zones"),
        [ZONE_TWO_LAYERS, ZONE_GND, RULE_AREA_LOCKED, RULE_AREA]
    );
}

#[tokio::test]
async fn references_leave_zones_and_rule_areas_out() {
    let scene = Scene::new(Kicad::board()).await;
    let body = filtered_zones(&scene, json!({"references": ["R1"]})).await;
    assert_eq!(body["total"], 0);
}

#[tokio::test]
async fn geometry_adds_the_polygons_as_kicad_sent_them() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region([110.0, 108.0, 148.0, 136.0]), "kinds": ["zone"]}))
        .await;
    assert!(body["zones"][1].get("polygons").is_none(), "{body}");
    let body = scene
        .query(json!({"region": region([110.0, 108.0, 148.0, 136.0]),
            "kinds": ["zone"], "geometry": true}))
        .await;
    let corners = |x0: f64, y0: f64, x1: f64, y1: f64| json!([{"x": x0, "y": y0}, {"x": x1, "y": y0}, {"x": x1, "y": y1}, {"x": x0, "y": y1}]);
    assert_eq!(
        body["zones"][1]["polygons"],
        json!([{"outline": corners(112.0, 110.0, 128.0, 124.0),
            "holes": [corners(118.0, 115.0, 122.0, 119.0)]}])
    );
    assert_eq!(
        body["zones"][4]["polygons"],
        json!([{"outline": corners(132.0, 110.0, 138.0, 116.0), "holes": []}])
    );
    // The outline is the geometry: no box beside it.
    assert!(body["zones"][1].get("box").is_none(), "{body}");
}

#[tokio::test]
async fn teardrop_zones_go_with_their_copper_and_are_never_listed_or_counted() {
    // KiCad 10.0.8's answers for the teardrop board: three teardrop zones and
    // three pours, and its via, which two of the teardrops are built on. Its
    // pads belong to footprints this board does not hold.
    let listed = |bytes: &[u8]| commands::GetItemsResponse::decode(bytes).unwrap().items;
    let mut kicad = Kicad::board();
    kicad.items.extend(listed(TEARDROP_ZONES));
    kicad.items.extend(
        listed(TEARDROP_COPPER)
            .into_iter()
            .filter(|any| any_type_name(any) == VIA),
    );
    let scene = Scene::new(kicad).await;
    let body = scene
        .query(json!({"region": region([104.0, 49.0, 106.0, 51.0]), "match": "intersecting"}))
        .await;
    assert_eq!(body["vias"].as_array().unwrap().len(), 1, "{body}");
    // The two planes cover the via; none of the teardrop zones, which lie
    // within it, is a row.
    assert_eq!(
        uuids(&body, "zones"),
        [
            "23dd58c9-cac9-4c22-9308-cba8abec69d3",
            "aa5cbc9e-2755-49b9-b5bf-6e2d718a6385",
        ]
    );
    assert_eq!(body["total"], 3);
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["complete"], true, "{body}");
}

/// KiCad 10.0.8 never sends a zone of a type but copper, graphical, rule area
/// and teardrop (`ZONE::Serialize`, `pcbnew/zone.cpp:258-265`), so the test
/// makes one by setting the type of a zone's message to unknown, and another
/// to a number the enum lacks. The read fails, as `list_zones` does for
/// them, filing one pending issue report that is sent to no one.
#[tokio::test]
async fn a_zone_of_a_type_kicad_never_sends_fails_the_read() {
    let id = "00000000-0000-0000-0000-000000000653";
    for (kind, says) in [
        (ZoneType::ZtUnknown as i32, "unsupported KiCad type"),
        (99, "unknown KiCad type 99"),
    ] {
        let mut kicad = Kicad::board();
        let mut odd = zone(&kicad, ZONE_GND);
        odd.id = Some(Kiid { value: id.into() });
        odd.r#type = kind;
        kicad.items.push(pack_any(&odd, ZONE));
        let scene = Scene::new(kicad).await;
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&scene.handler);
        let (error, body) = scene
            .call(json!({"region": region([110.0, 108.0, 130.0, 126.0])}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(id) && message.contains(says), "{body}");
        #[cfg(feature = "issue-reporting")]
        {
            assert_eq!(reporter.list_pending().len(), 1, "{body}");
            assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0, "{body}");
        }
    }
}

#[tokio::test]
async fn a_graphical_zone_is_listed_as_a_zone_of_its_kind() {
    let id = "6dfd90bb-41a5-402e-8389-0d1e1490fe66";
    let mut kicad = Kicad::board();
    kicad.items.extend(
        commands::GetItemsResponse::decode(GRAPHICAL_ZONE)
            .unwrap()
            .items,
    );
    let scene = Scene::new(kicad).await;
    let body = zones_in(&scene, [149.0, 99.0, 157.0, 105.0], "contained").await;
    assert_eq!(uuids(&body, "zones"), [id]);
    assert_eq!(body["zones"][0]["kind"], "graphical");
    assert_eq!(body["zones"][0]["layers"], json!(["F.SilkS"]));
    assert!(body["zones"][0].get("net").is_none(), "{body}");
}

/// A board file cannot hold a zone of two polygons: its writer prints the
/// first, outline and holes, as `(polygon ...)` chains
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp:3063-3073`) and its
/// parser makes every later chain a hole
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp:8435-8437`,
/// `ZONE::AddPolygon`, `pcbnew/zone.cpp:1246-1257`). A live KiCad can send one after an API
/// create (`UnpackPolySet`, `common/api/api_utils.cpp:201-217`; each polygon is
/// a `PolygonWithHoles` of the message, `PackPolySet`, 177-198), so no capture
/// holds it and the test gives zone_gnd's message two.
#[tokio::test]
async fn a_zone_of_two_outlines_meets_the_region_by_either() {
    let mut kicad = Kicad::board();
    let id = "00000000-0000-0000-0000-000000000654";
    let mut two = zone(&kicad, ZONE_GND);
    two.id = Some(Kiid { value: id.into() });
    let square = |x0: f64, y0: f64, x1: f64, y1: f64| PolygonWithHoles {
        outline: Some(PolyLine {
            nodes: [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .into_iter()
                .map(
                    |(x, y)| copperpour_ipc::gen::kiapi::common::types::PolyLineNode {
                        geometry: Some(NodeGeometry::Point(copperpour_ipc::builders::vec2(x, y))),
                    },
                )
                .collect(),
            closed: true,
        }),
        holes: Vec::new(),
    };
    two.outline = Some(PolySet {
        polygons: vec![
            square(150.0, 100.0, 154.0, 104.0),
            square(158.0, 100.0, 162.0, 104.0),
        ],
    });
    kicad.items.push(pack_any(&two, ZONE));
    let scene = Scene::new(kicad).await;
    let listed = |area: [f64; 4], matching: &str| {
        let scene = &scene;
        let matching = matching.to_string();
        async move {
            let body = zones_in(scene, area, &matching).await;
            uuids(&body, "zones") == [id]
        }
    };
    // Either polygon alone meets the region; the gap between them does not.
    assert!(listed([149.0, 99.0, 155.0, 105.0], "intersecting").await);
    assert!(listed([157.0, 99.0, 163.0, 105.0], "intersecting").await);
    // Wholly inside the first polygon, clear of every edge.
    assert!(listed([151.0, 101.0, 152.0, 102.0], "intersecting").await);
    assert!(!listed([155.0, 99.0, 157.0, 105.0], "intersecting").await);
    // Contained holds every outline.
    assert!(!listed([157.0, 99.0, 163.0, 105.0], "contained").await);
    assert!(listed([149.0, 99.0, 163.0, 105.0], "contained").await);
}

/// KiCad's message always has an outline (`ZONE::Serialize`); a zone without
/// one, or whose polygon has no vertices, cannot be placed, so the read fails
/// and names it.
#[tokio::test]
async fn a_zone_without_an_outline_fails_the_read() {
    let empty = PolySet {
        polygons: vec![PolygonWithHoles {
            outline: Some(PolyLine {
                nodes: Vec::new(),
                closed: true,
            }),
            holes: Vec::new(),
        }],
    };
    for (outline, id) in [
        (None, "00000000-0000-0000-0000-000000000655"),
        (Some(empty), "00000000-0000-0000-0000-000000000657"),
    ] {
        let mut kicad = Kicad::board();
        let mut bare = zone(&kicad, ZONE_GND);
        bare.id = Some(Kiid { value: id.into() });
        bare.outline = outline;
        kicad.items.push(pack_any(&bare, ZONE));
        let scene = Scene::new(kicad).await;
        let (error, body) = scene
            .call(json!({"region": region([110.0, 108.0, 130.0, 126.0]), "kinds": ["zone"]}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
        assert!(body["message"].as_str().unwrap().contains(id), "{body}");
        assert!(
            body["message"].as_str().unwrap().contains("has no outline"),
            "{body}"
        );
    }
}

/// A node with no geometry, or an arc node lacking a point, is not a ring
/// the query can read: the read fails through `ring_points`, and names the zone.
#[tokio::test]
async fn a_zone_ring_that_cannot_be_read_fails_the_read() {
    use copperpour_ipc::gen::kiapi::common::types::{ArcStartMidEnd, PolyLineNode};
    let vertex = |x: f64, y: f64| PolyLineNode {
        geometry: Some(NodeGeometry::Point(copperpour_ipc::builders::vec2(x, y))),
    };
    let blank = PolyLineNode { geometry: None };
    let arc = |mid: bool| PolyLineNode {
        geometry: Some(NodeGeometry::Arc(ArcStartMidEnd {
            start: Some(copperpour_ipc::builders::vec2(113.0, 112.0)),
            mid: mid.then(|| copperpour_ipc::builders::vec2(114.0, 111.0)),
            end: Some(copperpour_ipc::builders::vec2(115.0, 112.0)),
        })),
    };
    for (nodes, id, says) in [
        (
            vec![vertex(112.0, 110.0), blank, vertex(128.0, 124.0)],
            "00000000-0000-0000-0000-000000000658",
            "a node has no geometry",
        ),
        (
            vec![vertex(112.0, 110.0), arc(false), vertex(128.0, 124.0)],
            "00000000-0000-0000-0000-000000000659",
            "an arc node lacks a start, mid or end point",
        ),
    ] {
        let mut kicad = Kicad::board();
        let mut broken = zone(&kicad, ZONE_GND);
        broken.id = Some(Kiid { value: id.into() });
        broken.outline = Some(PolySet {
            polygons: vec![PolygonWithHoles {
                outline: Some(PolyLine {
                    nodes,
                    closed: true,
                }),
                holes: Vec::new(),
            }],
        });
        kicad.items.push(pack_any(&broken, ZONE));
        let scene = Scene::new(kicad).await;
        let (error, body) = scene
            .call(json!({"region": region([110.0, 108.0, 130.0, 126.0]), "kinds": ["zone"]}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(id) && message.contains(says), "{body}");
    }
}

/// KiCad lists each zone once; a UUID twice fails the read, as for any item.
#[tokio::test]
async fn a_zone_uuid_listed_twice_fails_the_read() {
    let mut kicad = Kicad::board();
    let again = zone(&kicad, ZONE_GND);
    kicad.items.push(pack_any(&again, ZONE));
    let scene = Scene::new(kicad).await;
    let (error, body) = scene
        .call(json!({"region": region([110.0, 108.0, 130.0, 126.0]), "kinds": ["zone"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("listed twice"),
        "{body}"
    );
}

/// A copper zone without a UUID: the read fails as it does for any item
/// without one.
#[tokio::test]
async fn a_zone_without_a_uuid_fails_the_read() {
    let mut kicad = Kicad::board();
    let mut nameless = zone(&kicad, ZONE_GND);
    nameless.id = None;
    kicad.items.push(pack_any(&nameless, ZONE));
    let scene = Scene::new(kicad).await;
    let (error, body) = scene
        .call(json!({"region": region([110.0, 108.0, 130.0, 126.0]), "kinds": ["zone"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("without a UUID"),
        "{body}"
    );
}

/// A board text that does not parse cannot give a zone's lock: the rows are
/// listed, each with a null lock, as for a zone the text lacks.
#[tokio::test]
async fn a_board_text_that_does_not_parse_gives_zones_a_null_lock() {
    let mut kicad = Kicad::board();
    kicad.texts = vec!["(kicad_pcb (version".to_string()];
    let scene = Scene::new(kicad).await;
    let body = zones_in(&scene, [110.0, 108.0, 130.0, 126.0], "contained").await;
    let rows = body["zones"].as_array().unwrap();
    assert!(!rows.is_empty(), "{body}");
    assert!(rows.iter().all(|row| row["locked"].is_null()), "{body}");
}

/// The lock comes from the board text; a zone whose UUID that text does not
/// hold has none to report. The test gives zone_gnd's message a UUID the
/// fixture's text lacks. A live KiCad sends the items and the text from one
/// board state, so this models the lookup finding nothing, not an unsaved zone.
#[tokio::test]
async fn a_zone_the_board_text_lacks_has_a_null_lock() {
    let mut kicad = Kicad::board();
    let id = "00000000-0000-0000-0000-000000000659";
    let mut unsaved = zone(&kicad, ZONE_GND);
    unsaved.id = Some(Kiid { value: id.into() });
    kicad.items.push(pack_any(&unsaved, ZONE));
    let scene = Scene::new(kicad).await;
    let body = zones_in(&scene, [110.0, 108.0, 130.0, 126.0], "contained").await;
    let row = body["zones"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["uuid"] == id)
        .unwrap();
    assert!(row["locked"].is_null(), "{row}");
}

/// Run only on a disposable copy of the fixture board open in pcbnew: it
/// moves the zones, rule areas and via this query lists in a block around
/// zone_gnd and its cutout with `transform_pcb_items`, compares their outlines
/// with pcbnew's own move in `oracle.json`, takes the move back with one KiCad
/// undo, checks the board text is as found, and never saves.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-core
/// --locked live_queried_zones_move_with_their_block -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a disposable copy of the kinds board open in pcbnew and its API socket"]
async fn live_queried_zones_move_with_their_block() {
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_TRANSFORM_FIXTURE")
            .expect("name a disposable copy of the kinds board, open in pcbnew"),
    );
    let address = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET");
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: address.clone(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    // The tool's answer, and whether it was an error.
    let call = |name: &str, mut args: Value| {
        args["board"] = json!(path);
        let message = json!({"jsonrpc": "2.0", "id": 653, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let handler = &handler;
        async move {
            let result = handler
                .handle_message(message)
                .await
                .unwrap()
                .result
                .unwrap();
            let text = result["content"][0]["text"].as_str().unwrap();
            let body = serde_json::from_str(text).unwrap_or_else(|_| json!({"message": text}));
            (result["isError"] == true, body)
        }
    };
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/pcb_item_transform_kicad10/oracle.json"
    ))
    .unwrap();
    // Each listed zone's outline and cutouts in nm, by UUID, in pcbnew's
    // oracle form: the outline's points, and each cutout's.
    let outlines = |body: &Value| -> BTreeMap<String, Value> {
        let nm = |p: &Value| {
            let at = |axis: &str| (p[axis].as_f64().unwrap() * 1e6).round() as i64;
            json!([at("x"), at("y")])
        };
        let line = |line: &Value| Value::Array(line.as_array().unwrap().iter().map(nm).collect());
        let mut out = BTreeMap::new();
        for row in body["zones"].as_array().unwrap() {
            let polygon = &row["polygons"][0];
            out.insert(
                row["uuid"].as_str().unwrap().to_string(),
                json!({
                    "outline": line(&polygon["outline"]),
                    "holes": polygon["holes"].as_array().unwrap().iter().map(line).collect::<Vec<_>>(),
                }),
            );
        }
        out
    };
    let pcbnew = |case: &str, ids: &[String]| -> BTreeMap<String, Value> {
        ids.iter()
            .map(|id| {
                let item = &oracle["cases"][case][id];
                (
                    id.clone(),
                    json!({"outline": item["outline"], "holes": item["holes"]}),
                )
            })
            .collect()
    };
    let [x0, y0, x1, y1] = [110.0, 108.0, 148.0, 126.0];
    let asked = |area: [f64; 4]| json!({"region": region(area), "kinds": ["via", "zone"], "geometry": true});
    let (error, found) = call("query_pcb_items", asked([x0, y0, x1, y1])).await;
    assert!(!error, "{found}");
    assert_eq!(
        uuids(&found, "zones"),
        [
            ZONE_TWO_LAYERS,
            ZONE_GND,
            ZONE_LOCKED,
            RULE_AREA_LOCKED,
            RULE_AREA
        ]
    );
    assert_eq!(
        uuids(&found, "vias"),
        ["396ccf33-8665-426c-aba1-4d97b1a40401"]
    );
    // The locked zone and rule area stay where they are: the query says so.
    let mut ids = Vec::new();
    for key in ["zones", "vias"] {
        for row in found[key].as_array().unwrap() {
            if row["locked"] == false {
                ids.push(row["uuid"].as_str().unwrap().to_string());
            }
        }
    }
    assert_eq!(ids.len(), 4, "{found}");
    let zone_ids: Vec<String> = ids
        .iter()
        .filter(|id| *id != "396ccf33-8665-426c-aba1-4d97b1a40401")
        .cloned()
        .collect();
    let held = outlines(&found);
    for id in &zone_ids {
        assert_eq!(
            held[id],
            pcbnew("held", std::slice::from_ref(id))[id],
            "{id}"
        );
    }
    let (x, y) = (
        oracle["offset_nm"][0].as_i64().unwrap(),
        oracle["offset_nm"][1].as_i64().unwrap(),
    );
    let (dx, dy) = (nm_to_mm(x), nm_to_mm(y));
    let args = json!({"uuids": ids, "offset": {"x": dx, "y": dy}});
    let (error, plan) = call("transform_pcb_items", args.clone()).await;
    assert!(!error, "{plan}");
    let mut apply = args;
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, applied) = call("transform_pcb_items", apply).await;
    assert!(!error, "{applied}");
    let moved = call(
        "query_pcb_items",
        asked([x0 + dx, y0 + dy, x1 + dx, y1 + dy]),
    )
    .await;
    KiCadIpcClient::new(address)
        .run_action("common.Interactive.undo")
        .unwrap();
    let (error, undone) = call("query_pcb_items", asked([x0, y0, x1, y1])).await;
    assert!(!error, "{undone}");
    let (error, moved) = moved;
    assert!(!error, "{moved}");
    let after = outlines(&moved);
    for id in &zone_ids {
        assert_eq!(
            after[id],
            pcbnew("offset", std::slice::from_ref(id))[id],
            "{id}"
        );
    }
    assert_eq!(undone["revision"], found["revision"]);
}

#[tokio::test]
async fn an_outline_arc_is_the_arc_widened_by_the_chord_error_not_its_box() {
    let mut kicad = Kicad::board();
    kicad
        .items
        .extend(commands::GetItemsResponse::decode(ARC_ZONES).unwrap().items);
    let scene = Scene::new(kicad).await;
    let listed = |area: [f64; 4]| {
        let scene = &scene;
        async move {
            let body = zones_in(scene, area, "intersecting").await;
            let found = uuids(&body, "zones");
            found.contains(&ARC_ZONE.to_string())
        }
    };
    // The region's corner lies 0.0407 mm outside the rounded corner: the
    // zone's box, which KiCad's crossing selection tests first, meets this
    // region; the zone does not.
    assert!(!listed([150.15, 109.0, 150.3, 109.15]).await);
    // This region's corner lies 0.03 mm inside the corner's copper.
    assert!(listed([150.10, 108.95, 150.3, 109.2]).await);
    // The mid of the corner's arc is a point of the chords; a corner of the
    // region 50 nm outside the arc there meets the chords widened by their
    // 100 nm chord error, one 150 nm outside does not.
    assert!(listed([150.1068124, 108.9868124, 150.3, 109.2]).await);
    assert!(!listed([150.106883, 108.986883, 150.3, 109.2]).await);
    // A ring that held an arc widens its straight sides too: the left side,
    // x = 146.88 mm, meets a region whose edge is 50 nm outside it, not one
    // 150 nm outside.
    assert!(listed([146.5, 107.0, 146.87995, 108.0]).await);
    assert!(!listed([146.5, 107.0, 146.87985, 108.0]).await);
    // The whole outline lies in a region 150 nm wider than the box on each
    // side, not in one that is the box: the chords of its arcs are widened by
    // the chord error, 100 nm, so KiCad's window selection, which tests the
    // box, would list it for the second region and this does not.
    let body = zones_in(
        &scene,
        [146.87985, 99.15985, 150.18015, 109.06015],
        "contained",
    )
    .await;
    assert_eq!(uuids(&body, "zones"), [ARC_ZONE]);
    let body = zones_in(&scene, [146.88, 99.16, 150.18, 109.06], "contained").await;
    assert_eq!(uuids(&body, "zones"), Vec::<String>::new());
    // It crosses the region, as does the capture's other zone, which reaches
    // into it.
    assert_eq!(body["crossing_count"], 2);
    // Wholly inside its copper, clear of every edge.
    assert!(listed([147.9, 100.0, 148.1, 102.0]).await);
}

#[tokio::test]
async fn geometry_gives_an_arc_node_as_start_mid_and_end() {
    let mut kicad = Kicad::board();
    kicad
        .items
        .extend(commands::GetItemsResponse::decode(ARC_ZONES).unwrap().items);
    let scene = Scene::new(kicad).await;
    let body = scene
        .query(
            json!({"region": region([146.0, 99.0, 151.0, 110.0]), "kinds": ["zone"],
            "geometry": true}),
        )
        .await;
    assert_eq!(uuids(&body, "zones"), [ARC_ZONE]);
    let outline = &body["zones"][0]["polygons"][0]["outline"];
    assert_eq!(outline.as_array().unwrap().len(), 8);
    assert_eq!(
        outline[0],
        json!({"type": "arc", "start": {"x": 149.28, "y": 105.91},
            "mid": {"x": 149.206777, "y": 106.086777},
            "end": {"x": 149.03, "y": 106.16}})
    );
}
