//! Served checks of `query_pcb_items` against a KiCad double that answers
//! with KiCad 10.0.8's own captures of `pcb_item_transform_kicad10.kicad_pcb`
//! (`pcb_item_transform_kicad10/README.md`) or of `pcb_item_query_kicad10.kicad_pcb`
//! (`pcb_item_query_kicad10/README.md`): its items, its groups, its enabled
//! layers and KiCad's box of every item and group. The board text it serves
//! is that file. Only an item a test adds, which KiCad never saw, has a box
//! the test states.
use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_refusing;
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::common::commands;
use copperpour_ipc::proto::kiapi::common::types::{
    Distance, GraphicBezierAttributes, ItemRequestStatus, Kiid, PolyLineNode, PolySet,
};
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
macro_rules! query_capture {
    ($file:literal) => {
        include_bytes!(concat!(
            "../../../copperpour-core/tests/fixtures/pcb_item_query_kicad10/",
            $file
        ))
    };
}

/// The query board: a board's drawings, two points, a track and a group
/// (`pcb_item_query_kicad10/README.md`).
const QUERY_BOARD: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/pcb_item_query_kicad10/pcb_item_query_kicad10.kicad_pcb"
);
const QUERY_ITEMS: [&[u8]; 4] = [
    query_capture!("shapes.ipc.bin"),
    query_capture!("points.ipc.bin"),
    query_capture!("dimensions.ipc.bin"),
    query_capture!("tracks.ipc.bin"),
];
const QUERY_GROUPS: &[u8] = query_capture!("groups.ipc.bin");
const QUERY_BOXES: &[u8] = query_capture!("item_boxes.ipc.bin");
const QUERY_LAYERS: &[u8] = query_capture!("enabled_layers.ipc.bin");
// The query board's items, as its README names them.
const Q_TRIANGLE: &str = "ac7cd94c-9bf5-4cc8-a6e9-e584330ce48d";
const Q_CIRCLE: &str = "83b10aa2-695e-4862-850d-493c587604ea";
const Q_PENTAGON: &str = "39d977b0-afac-4c92-aba0-ce72ea15bf9e";
const Q_ROUNDED: &str = "bdf88496-ed7a-46f5-a47a-231ec6818064";
const Q_HATCHED: &str = "32f629e0-1786-45cb-9c38-3485172735ff";
const Q_ARC_POLYGON: &str = "c2c3ed17-916a-48fe-b3d5-c1da008b745e";
const Q_COPPER_SEGMENT: &str = "8557baa1-fa97-4dd0-b8d3-f6975e5a1c73";
const Q_DIMENSION: &str = "dcc38b4e-2f85-4448-85ea-779f105e573a";
const Q_POINT_GROUPED: &str = "068fb9e8-ff9d-488c-ba79-fe23ff7d4c8f";
const Q_POINT_ALONE: &str = "910ad21f-1851-459d-9d19-28d0d01e0ff7";
const Q_TRACK: &str = "8c68083f-d9ab-466b-acae-fc2d81996dea";
const Q_GROUP: &str = "35d68e18-d5d8-4773-a5a6-df1e546e5656";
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
const INNER_VIA: &str = "9b98ffbe-27fe-4b2b-a7b0-9f8699c17720";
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
const ARC_ZONES: &[u8] =
    include_bytes!("../../../copperpour-core/tests/fixtures/models-3d/royalblue.zones.ipc.bin");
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
const GRAPHICAL_ZONE: &[u8] =
    include_bytes!("../../../copperpour-core/tests/fixtures/zone_graphical_kicad10.ipc.bin");
/// KiCad 10.0.8's answer for a copper zone on F.Cu on no net; see the README
/// beside it.
const COPPER_ZONE_NO_NET: &[u8] =
    include_bytes!("../../../copperpour-core/tests/fixtures/zone_copper_no_net_kicad10.ipc.bin");
/// The board's texts, text box and graphics, as its README names them.
const TEXT_CENTRED: &str = "ed03cddb-89f0-4402-811c-c42daae39c81";
const TEXT_LEFT_30: &str = "8b5fb671-6078-40a5-b32d-6e30ec908755";
const TEXT_MULTILINE: &str = "5dd5020d-0e3f-4eee-b653-b4a96ad4df0b";
const TEXT_MIRRORED: &str = "ac97b337-6da1-423a-833d-e225945853df";
const TEXT_KNOCKOUT: &str = "1cd531d6-e328-4fe1-8b21-683d77109479";
const TEXT_LOCKED: &str = "99c2fc57-728b-4c1e-8287-079820d10778";
const TEXT_GROUPED: &str = "ee1d28ce-633e-48a3-9285-19d77b920bd3";
/// The seven texts in UUID order.
const TEXTS: [&str; 7] = [
    TEXT_KNOCKOUT,
    TEXT_MULTILINE,
    TEXT_LEFT_30,
    TEXT_LOCKED,
    TEXT_MIRRORED,
    TEXT_CENTRED,
    TEXT_GROUPED,
];
const TEXT_BOX: &str = "cfce4625-a94f-4851-815a-d2560a456841";
const GRAPHIC_SEGMENT: &str = "a2885af4-60b0-428a-b775-dcd5d61d0db1";
const GRAPHIC_RECTANGLE: &str = "d003f2ea-312a-495a-8256-599856b55f28";
const GRAPHIC_ROUNDED: &str = "dd96496c-36a3-4820-8819-83e89fc79a30";
const GRAPHIC_ARC: &str = "4f146f35-72f6-49a9-8303-20960c6e1c8d";
const GRAPHIC_CIRCLE: &str = "f613284e-1758-4747-bed4-ce99a6ceae58";
const GRAPHIC_POLYGON: &str = "69015b8e-ce66-472b-ba64-c91ef1c7aa12";
const GRAPHIC_BEZIER: &str = "aa1429b3-052e-409f-b745-5ff1f427ac56";
const GRAPHIC_COPPER: &str = "68957760-5eb5-4c79-8fe1-b75b147d9f19";
const GRAPHIC_LOCKED: &str = "d7a70902-c034-489b-8580-8b42c2d2ad40";
const GRAPHIC_GROUPED: &str = "96f65347-cafb-4759-bf45-da9a15caf068";
const EDGE_CUTS: &str = "fd4018b2-b1c6-46a8-a626-3e3ecfbd4e79";
/// The layers both boards have enabled, in the order of KiCad's layer ids.
const BOARD_LAYERS: &str = "F.Cu, B.Cu, B.Adhes, F.Adhes, B.Paste, F.Paste, B.SilkS, F.SilkS, \
    B.Mask, F.Mask, Dwgs.User, Cmts.User, Eco1.User, Eco2.User, Edge.Cuts, Margin, B.CrtYd, \
    F.CrtYd, B.Fab, F.Fab, User.1, User.2, User.3, User.4";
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
// The board's groups the tests name, as its README does.
const FLAT_VIA_TRACK: &str = "1b291518-96d0-44dc-bc77-3d4f5a424991";
const FLAT_KINDS: &str = "4b7fc793-81d8-4490-bb07-88d663dc99f0";
const INNER: &str = "11369ef1-3a5b-4c95-af61-f91fcb30e7ad";
const OUTER: &str = "c726217b-52ef-47c6-bb8c-c7a0412989d0";
const LOCKED: &str = "ce97d006-d9a9-4371-bc45-98f7008a8ccf";
const THREE: &str = "07dcbb38-a16c-4021-90aa-137b37777382";
const THREE_VIA: &str = "ab25ca20-e715-4243-9404-8a79df88742a";
const THREE_TRACK_A: &str = "5b4f3d5a-ee77-494c-9d34-fa7f340fdd46";
const THREE_TRACK_B: &str = "e10cf4bf-67e4-4c81-97c5-c815fe3d287a";
/// The nested pair INNER in OUTER: INNER's track and via, and a region over
/// them alone, which `outer_track` leaves at its end.
const INNER_BLOCK: [f64; 4] = [99.5, 96.5, 104.5, 97.5];
/// U1, its track and its via. Of the board's other items, only the Edge.Cuts
/// rectangle around the whole board has a box that reaches it.
const U1_BLOCK: [f64; 4] = [121.0, 87.5, 128.0, 92.0];

/// What the double answers with, and what it was asked.
struct Kicad {
    items: Vec<prost_types::Any>,
    groups: Vec<prost_types::Any>,
    /// KiCad's `GetBoundingBox` of every item and group of the board, and its
    /// `GetBoardEnabledLayers`, as captured.
    captured_boxes: &'static [u8],
    enabled_layers: &'static [u8],
    /// Boxes of the items a test adds, by KIID: x, y, width and height in mm.
    boxes: BTreeMap<String, [f64; 4]>,
    /// The board text each `SaveDocumentToString` answers with, in turn; the
    /// last one repeats.
    texts: Vec<String>,
    saves: usize,
    sent: Vec<String>,
    /// The classes each `GetItems` asked for, in the order asked.
    asked: Vec<Vec<i32>>,
    /// Answer a `GetItems` for groups with an OK envelope and no response.
    groups_unanswered: bool,
}

impl Kicad {
    fn board() -> Self {
        let listed = |bytes: &[u8]| commands::GetItemsResponse::decode(bytes).unwrap().items;
        Self {
            items: ITEMS.iter().flat_map(|bytes| listed(bytes)).collect(),
            groups: listed(GROUPS),
            captured_boxes: ITEM_BOXES,
            enabled_layers: ENABLED_LAYERS,
            boxes: BTreeMap::new(),
            texts: vec![BOARD.to_string()],
            saves: 0,
            sent: Vec::new(),
            asked: Vec::new(),
            groups_unanswered: false,
        }
    }

    /// The query board: graphics of each fill, a dimension, points, a
    /// group of a point and a track.
    fn query_board() -> Self {
        let listed = |bytes: &[u8]| commands::GetItemsResponse::decode(bytes).unwrap().items;
        Self {
            items: QUERY_ITEMS.iter().flat_map(|bytes| listed(bytes)).collect(),
            groups: listed(QUERY_GROUPS),
            captured_boxes: QUERY_BOXES,
            enabled_layers: QUERY_LAYERS,
            boxes: BTreeMap::new(),
            texts: vec![QUERY_BOARD.to_string()],
            saves: 0,
            sent: Vec::new(),
            asked: Vec::new(),
            groups_unanswered: false,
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
        "kiapi.board.types.ReferencePoint" => Kot::KotPcbPoint,
        "kiapi.board.types.Dimension" => Kot::KotPcbDimension,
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
            kicad.asked.push(request.types.clone());
            if kicad.groups_unanswered && request.types.contains(&(Kot::KotPcbGroup as i32)) {
                return None;
            }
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
            let captured = commands::GetBoundingBoxResponse::decode(kicad.captured_boxes).unwrap();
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
            value: kicad.enabled_layers.to_vec(),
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
        std::fs::write(&path, &kicad.texts[0]).unwrap();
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
    assert_eq!(body["groups"], json!([]));
    assert_eq!(body["footprints"][0]["group"], Value::Null);
    assert_eq!(body["complete"], true);
    assert_eq!(body["source"], "ipc");
    // One tool call reads the board text, the eight kinds in one request,
    // each other class the block counts in a request of its own, generators and
    // points among them, the groups in another, every box in one request, and
    // the board text again. The double refuses generators before they reach this
    // record.
    let sent = scene.sent();
    let count = |name: &str| sent.iter().filter(|sent| *sent == name).count();
    assert_eq!(sent.len(), 10, "{sent:?}");
    assert_eq!(count("SaveDocumentToString"), 2, "{sent:?}");
    assert_eq!(count("GetItems"), 7, "{sent:?}");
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
        json!({"uuid": ARC_90, "group": null, "net": "ARCS", "layer": "F.Cu", "locked": false,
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
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-tools-pcb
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

/// Run only on a disposable copy of the fixture board open in pcbnew: it
/// queries INNER's members, which leave OUTER in part, expands the query to
/// OUTER's other member, moves OUTER by its UUID with `transform_pcb_items`,
/// compares the moved items with pcbnew's own move in `oracle.json`, takes
/// the move back with one KiCad undo, checks the board text is as found, and
/// never saves.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-tools-pcb
/// --locked live_queried_group_moves_whole_by_its_uuid -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a disposable copy of the kinds board open in pcbnew and its API socket"]
async fn live_queried_group_moves_whole_by_its_uuid() {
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
    let nm = |p: &Value| {
        let at = |axis: &str| (p[axis].as_f64().unwrap() * 1e6).round() as i64;
        [at("x"), at("y")]
    };
    // Each listed item's points in nm, by UUID: a via's centre, a track's ends.
    let points = |body: &Value| -> BTreeMap<String, Vec<[i64; 2]>> {
        let mut out = BTreeMap::new();
        for row in body["vias"].as_array().unwrap() {
            out.insert(row["uuid"].as_str().unwrap().to_string(), vec![nm(row)]);
        }
        for row in body["tracks"].as_array().unwrap() {
            let ends = vec![nm(&row["start"]), nm(&row["end"])];
            out.insert(row["uuid"].as_str().unwrap().to_string(), ends);
        }
        out
    };
    let pcbnew = |case: &str, ids: &[String]| -> BTreeMap<String, Vec<[i64; 2]>> {
        let at = |p: &Value| [p[0].as_i64().unwrap(), p[1].as_i64().unwrap()];
        ids.iter()
            .map(|id| {
                let item = &oracle["cases"][case][id];
                let held = match item["kind"].as_str().unwrap() {
                    "via" => vec![at(&item["at"])],
                    _ => vec![at(&item["start"]), at(&item["end"])],
                };
                (id.clone(), held)
            })
            .collect()
    };
    let [x0, y0, x1, y1] = INNER_BLOCK;
    let (error, part) = call("query_pcb_items", json!({"region": region(INNER_BLOCK)})).await;
    assert!(!error, "{part}");
    assert_eq!(group_uuids(&part), [INNER, OUTER]);
    assert_eq!(group(&part, INNER)["whole"], true);
    assert_eq!(group(&part, OUTER)["whole"], false);
    assert_eq!(part["complete"], false);
    let expand = json!({"region": region(INNER_BLOCK), "expand_groups": true});
    let (error, found) = call("query_pcb_items", expand).await;
    assert!(!error, "{found}");
    assert_eq!(uuids(&found, "tracks"), [INNER_TRACK, OUTER_TRACK]);
    assert_eq!(group(&found, OUTER)["whole"], true);
    assert_eq!(found["complete"], true);
    let ids: Vec<String> = points(&found).into_keys().collect();
    assert_eq!(points(&found), pcbnew("held", &ids));
    let (x, y) = (
        oracle["offset_nm"][0].as_i64().unwrap(),
        oracle["offset_nm"][1].as_i64().unwrap(),
    );
    let (dx, dy) = (nm_to_mm(x), nm_to_mm(y));
    let args = json!({"uuids": [OUTER], "offset": {"x": dx, "y": dy}});
    let (error, plan) = call("transform_pcb_items", args.clone()).await;
    assert!(!error, "{plan}");
    let mut apply = args;
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, applied) = call("transform_pcb_items", apply).await;
    assert!(!error, "{applied}");
    let moved =
        json!({"region": region([x0 + dx, y0 + dy, x1 + dx, y1 + dy]), "expand_groups": true});
    let moved = call("query_pcb_items", moved).await;
    KiCadIpcClient::new(address)
        .run_action("common.Interactive.undo")
        .unwrap();
    let (error, undone) = call(
        "query_pcb_items",
        json!({"region": region(INNER_BLOCK), "expand_groups": true}),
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
async fn a_layer_the_board_does_not_have_is_refused() {
    let scene = Scene::new(Kicad::board()).await;
    // The board has two copper layers and no User.5; a layer it has is
    // accepted whatever its kind, and the message names every layer it has.
    for (layers, layer) in [
        (["F.Cu", "In1.Cu"], "In1.Cu"),
        (["F.SilkS", "User.5"], "User.5"),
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
                "the board has no layer {layer}: its layers are {BOARD_LAYERS}"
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
    assert_eq!(uuids(&body, "texts"), TEXTS);
    assert_eq!(uuids(&body, "text_boxes"), [TEXT_BOX]);
    assert_eq!(uuids(&body, "graphics").len(), 11);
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
    assert_eq!((&body["shown"], &body["total"]), (&json!(4), &json!(48)));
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

/// A group entry of `body`, by UUID.
fn group<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["uuid"] == id)
        .unwrap_or_else(|| panic!("no group {id} in {body}"))
}

fn group_uuids(body: &Value) -> Vec<String> {
    uuids(body, "groups")
}

#[tokio::test]
async fn each_row_names_its_group_and_a_whole_group_is_one_entry() {
    let scene = Scene::new(Kicad::board()).await;
    // THREE: a via and two tracks, all inside.
    let three = region([111.5, 96.5, 116.5, 100.5]);
    let body = scene.query(json!({"region": three})).await;
    assert_eq!(uuids(&body, "vias"), [THREE_VIA]);
    assert_eq!(uuids(&body, "tracks"), [THREE_TRACK_A, THREE_TRACK_B]);
    for row in body["vias"]
        .as_array()
        .unwrap()
        .iter()
        .chain(body["tracks"].as_array().unwrap())
    {
        assert_eq!(row["group"], THREE, "{row}");
    }
    assert_eq!(
        body["groups"],
        json!([{"uuid": THREE, "name": "THREE", "locked": false, "group": null,
                "whole": true, "missing_count": 0, "missing_shown": 0,
                "missing_truncated": false, "missing": []}])
    );
    assert_eq!(body["complete"], true, "{body}");
    // The flat pair, and an item no group holds.
    let flat = region([99.8, 91.6, 104.4, 92.4]);
    let body = scene.query(json!({"region": flat})).await;
    assert_eq!(uuids(&body, "tracks"), [FLAT_TRACK]);
    assert_eq!(body["tracks"][0]["group"], FLAT_VIA_TRACK);
    assert_eq!(body["vias"][0]["group"], FLAT_VIA_TRACK);
    assert_eq!(group_uuids(&body), [FLAT_VIA_TRACK]);
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    assert_eq!(uuids(&body, "tracks"), [U1_TRACK]);
    assert_eq!(body["tracks"][0]["group"], Value::Null);
}

#[tokio::test]
async fn a_group_is_not_counted_in_not_covered_and_one_with_no_shown_row_is_not_reported() {
    let scene = Scene::new(Kicad::board()).await;
    // KiCad's box of FLAT_VIA_TRACK, its members' union and 0.25 mm, reaches
    // x 99.65 mm; the track's copper starts at x 99.9 mm.
    let body = scene
        .query(json!({"region": region([99.0, 91.6, 99.8, 92.4])}))
        .await;
    assert_eq!(body["total"], 0);
    assert_eq!(body["groups"], json!([]));
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["complete"], true);
    let body = scene
        .query(json!({"region": region([99.0, 91.6, 99.8, 92.4]), "match": "intersecting"}))
        .await;
    assert_eq!(body["total"], 0);
    assert_eq!(body["groups"], json!([]));
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["complete"], true);
}

/// A group the test adds around OUTER and U1's via, which KiCad never saw: the
/// fixture nests two deep, and only a third level shows the walk down through
/// the groups inside going past the first.
#[tokio::test]
async fn groups_nest_three_deep() {
    let top = "65300000-0000-4000-8000-0000000000c1";
    let mut kicad = Kicad::board();
    kicad.groups.push(pack_any(
        &Group {
            id: Some(Kiid { value: top.into() }),
            name: "TOP".into(),
            items: vec![
                Kiid {
                    value: OUTER.into(),
                },
                Kiid {
                    value: U1_VIA.into(),
                },
            ],
            ..Default::default()
        },
        "kiapi.board.types.Group",
    ));
    let scene = Scene::new(kicad).await;
    // INNER's members alone: each group above them has an entry and is not
    // whole, for `outer_track`.
    let body = scene.query(json!({"region": region(INNER_BLOCK)})).await;
    assert_eq!(group_uuids(&body), [INNER, top, OUTER]);
    assert_eq!(group(&body, INNER)["group"], OUTER);
    assert_eq!(group(&body, OUTER)["group"], top);
    assert_eq!(group(&body, top)["group"], Value::Null);
    assert_eq!(group(&body, INNER)["whole"], true);
    assert_eq!(group(&body, OUTER)["whole"], false);
    assert_eq!(group(&body, top)["whole"], false);
    // Expanded, the rest of the top group comes with them: all three whole.
    let body = scene
        .query(json!({"region": region(INNER_BLOCK), "expand_groups": true}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK, OUTER_TRACK]);
    assert_eq!(body["tracks"][1]["expanded"], true);
    for id in [INNER, top, OUTER] {
        assert_eq!(group(&body, id)["whole"], true, "{id}");
    }
    assert_eq!(body["complete"], true, "{body}");
    // U1's via alone, held by the top group: the two groups below it have
    // entries, with their items missing.
    let body = scene
        .query(json!({"region": region(U1_BLOCK), "kinds": ["via"]}))
        .await;
    assert_eq!(group_uuids(&body), [INNER, top, OUTER]);
    assert_eq!(group(&body, INNER)["missing_count"], 2);
    assert_eq!(group(&body, top)["whole"], false);
}

#[tokio::test]
async fn a_nested_group_is_whole_only_when_every_member_is_listed() {
    let scene = Scene::new(Kicad::board()).await;
    // INNER's track and via lie inside; `outer_track`, OUTER's own member,
    // runs from the via down past the region's edge.
    let body = scene.query(json!({"region": region(INNER_BLOCK)})).await;
    assert_eq!(body["vias"][0]["group"], INNER);
    assert_eq!(body["tracks"][0]["group"], INNER);
    assert_eq!(body["crossing_count"], 1);
    assert_eq!(group_uuids(&body), [INNER, OUTER]);
    let (inner, outer) = (group(&body, INNER), group(&body, OUTER));
    assert_eq!(
        (&inner["whole"], &inner["group"]),
        (&json!(true), &json!(OUTER))
    );
    assert_eq!(
        (&outer["whole"], &outer["group"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(
        outer["missing"],
        json!([{"uuid": OUTER_TRACK, "class": "track", "reason": "outside"}])
    );
    assert_eq!(outer["missing_count"], 1);
    assert_eq!(body["complete"], false);
    // Meeting the region is enough under intersecting: the group is whole. The
    // Edge.Cuts rectangle is an outline, which the region lies inside of, so
    // nothing is counted and the answer is complete.
    let body = scene
        .query(json!({"region": region(INNER_BLOCK), "match": "intersecting"}))
        .await;
    assert_eq!(body["tracks"][1]["group"], OUTER);
    assert_eq!(group(&body, OUTER)["whole"], true);
    assert_eq!(body["not_covered"], json!({}));
    assert_eq!(body["complete"], true, "{body}");
    // Only the via and `outer_track` lie inside: INNER misses its track, and
    // OUTER, whose own member is listed, is not whole for INNER's sake.
    let body = scene
        .query(json!({"region": region([103.5, 96.5, 104.5, 100.5]), "kinds": ["via", "track"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [OUTER_TRACK]);
    assert_eq!(group(&body, INNER)["whole"], false);
    assert_eq!(group(&body, OUTER)["missing_count"], 0);
    assert_eq!(group(&body, OUTER)["whole"], false);
    // Only `outer_track` meets this region: INNER holds no shown row, but
    // it lies inside OUTER, so it has its own entry, with its items missing,
    // and OUTER is not whole for its sake.
    let body = scene
        .query(json!({"region": region([103.5, 97.6, 104.5, 99.9]), "match": "intersecting", "kinds": ["via", "track"]}))
        .await;
    assert_eq!(group_uuids(&body), [INNER, OUTER]);
    assert_eq!(group(&body, INNER)["whole"], false);
    assert_eq!(
        group(&body, INNER)["missing"],
        json!([
            {"uuid": INNER_TRACK, "class": "track", "reason": "outside"},
            {"uuid": INNER_VIA, "class": "via", "reason": "outside"},
        ])
    );
    assert_eq!(group(&body, OUTER)["missing"], json!([]));
    assert_eq!(group(&body, OUTER)["whole"], false);
}

#[tokio::test]
async fn a_locked_group_says_so() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region([111.0, 91.0, 117.0, 93.0])}))
        .await;
    assert_eq!(group_uuids(&body), [LOCKED]);
    assert_eq!(group(&body, LOCKED)["locked"], true);
    assert_eq!(group(&body, LOCKED)["name"], "LOCKED");
}

#[tokio::test]
async fn a_group_is_whole_when_each_member_is_shown_and_names_the_rest_by_kind() {
    let scene = Scene::new(Kicad::board()).await;
    // FLAT_KINDS holds a text, a graphic, an arc and a zone, all of them
    // listed kinds: a region over them makes it whole.
    let body = scene
        .query(json!({"region": region([110.0, 127.0, 128.0, 140.0])}))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
    assert_eq!(group(&body, FLAT_KINDS)["whole"], true);
    // Over the arc alone, the others are read but outside, by the name `kinds`
    // gives their kind.
    let body = scene
        .query(json!({"region": region([123.5, 135.0, 126.5, 139.0])}))
        .await;
    assert_eq!(uuids(&body, "arcs"), [ARC_200]);
    assert_eq!(body["arcs"][0]["group"], FLAT_KINDS);
    let kinds = group(&body, FLAT_KINDS);
    assert_eq!(kinds["whole"], false);
    assert_eq!(kinds["missing_count"], 3);
    assert_eq!(
        kinds["missing"],
        json!([
            {"uuid": GRAPHIC_GROUPED, "class": "graphic", "reason": "outside"},
            {"uuid": TEXT_GROUPED, "class": "text", "reason": "outside"},
            {"uuid": ZONE_GROUPED, "class": "zone", "reason": "outside"},
        ])
    );
    assert_eq!(body["complete"], false);
}

#[tokio::test]
async fn expand_groups_adds_the_rest_of_each_top_level_group_and_says_so() {
    let scene = Scene::new(Kicad::board()).await;
    let plain = scene.query(json!({"region": region(INNER_BLOCK)})).await;
    assert_eq!(uuids(&plain, "tracks"), [INNER_TRACK]);
    assert!(!plain.to_string().contains("expanded"), "{plain}");
    let args = json!({"region": region(INNER_BLOCK), "expand_groups": true});
    let body = scene.query(args.clone()).await;
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK, OUTER_TRACK]);
    let added = &body["tracks"][1];
    assert_eq!(
        (&added["expanded"], &added["relation"]),
        (&json!(true), &json!("crossing"))
    );
    assert_eq!(added["group"], OUTER);
    assert!(body["tracks"][0].get("expanded").is_none(), "{body}");
    assert_eq!((&body["total"], &body["shown"]), (&json!(3), &json!(3)));
    assert_eq!(body["crossing_count"], 1);
    assert_eq!(group(&body, OUTER)["whole"], true);
    assert_eq!(body["complete"], true);
    assert_eq!(scene.query(args).await, body);
    // Rows wholly outside the region say so and follow the matches: THREE's
    // track b meets the region, track a and the via do not.
    let body = scene
        .query(json!({"region": region([115.5, 98.5, 116.5, 100.5]),
            "match": "intersecting", "expand_groups": true}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [THREE_TRACK_B, THREE_TRACK_A]);
    assert_eq!(body["tracks"][0]["relation"], "crossing");
    assert_eq!(body["tracks"][1]["relation"], "outside");
    assert!(body["tracks"][0].get("expanded").is_none(), "{body}");
    assert_eq!(body["vias"][0]["expanded"], true);
    assert_eq!(group(&body, THREE)["whole"], true);
    // An item a filter leaves out stays out.
    let body = scene
        .query(json!({"region": region(INNER_BLOCK), "expand_groups": true, "kinds": ["via"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), Vec::<String>::new());
    assert_eq!(group(&body, INNER)["whole"], false);
    let body = scene
        .query(json!({"region": region(INNER_BLOCK), "expand_groups": true, "layers": ["B.Cu"]}))
        .await;
    // The through via is on B.Cu too; the F.Cu tracks are not.
    assert_eq!(uuids(&body, "vias"), [INNER_VIA]);
    assert_eq!(body["total"], 1);
}

/// Rows come matches first, then the expanded rows, each by kind and key, and
/// `limit` takes them in that order.
#[tokio::test]
async fn limit_cuts_an_expanded_row_never_a_match_while_expanded_rows_remain() {
    let scene = Scene::new(Kicad::board()).await;
    // THREE's track b meets the region; its via and track a lie outside and
    // come with `expand_groups`. By kind alone the via would come first.
    let args = json!({"region": region([115.5, 98.5, 116.5, 100.5]),
        "match": "intersecting", "expand_groups": true, "limit": 1});
    let body = scene.query(args.clone()).await;
    assert_eq!(uuids(&body, "tracks"), [THREE_TRACK_B]);
    assert_eq!(uuids(&body, "vias"), Vec::<String>::new());
    assert_eq!(
        (&body["total"], &body["shown"], &body["truncated"]),
        (&json!(3), &json!(1), &json!(true))
    );
    assert_eq!(
        group(&body, THREE)["missing"],
        json!([
            {"uuid": THREE_TRACK_A, "class": "track", "reason": "cut"},
            {"uuid": THREE_VIA, "class": "via", "reason": "cut"},
        ])
    );
    let mut more = args;
    more["limit"] = json!(2);
    let body = scene.query(more).await;
    assert_eq!(uuids(&body, "tracks"), [THREE_TRACK_B]);
    assert_eq!(uuids(&body, "vias"), [THREE_VIA]);
    assert_eq!(body["vias"][0]["expanded"], true);
    assert_eq!(
        group(&body, THREE)["missing"],
        json!([{"uuid": THREE_TRACK_A, "class": "track", "reason": "cut"}])
    );
}

#[tokio::test]
async fn an_item_is_listed_once_however_deep_its_groups_nest() {
    let scene = Scene::new(Kicad::board()).await;
    // Over both groups, expanded: INNER's two members and OUTER's own, each
    // once; the groups are not counted.
    let args = json!({"region": region([99.5, 96.5, 104.5, 100.5]), "expand_groups": true});
    let body = scene.query(args.clone()).await;
    assert_eq!((&body["total"], &body["shown"]), (&json!(3), &json!(3)));
    assert_eq!(body["crossing_count"], 0);
    assert_eq!(group_uuids(&body), [INNER, OUTER]);
    let mut cut = args;
    cut["limit"] = json!(2);
    let body = scene.query(cut).await;
    // The via, then the tracks by UUID: `outer_track` is cut, and OUTER with it.
    assert_eq!(uuids(&body, "vias"), [INNER_VIA]);
    assert_eq!(uuids(&body, "tracks"), [INNER_TRACK]);
    assert_eq!(body["truncated"], true);
    assert_eq!(group(&body, INNER)["whole"], true);
    assert_eq!(
        group(&body, OUTER)["missing"],
        json!([{"uuid": OUTER_TRACK, "class": "track", "reason": "cut"}])
    );
    assert_eq!(body["complete"], false);
}

/// A group the test adds, which KiCad never writes: its members are items the
/// board does not hold, where KiCad's group holds its own
/// (`pcbnew/pcb_group.cpp:67-71`, 10.0.8). Twenty-five pin the cap of twenty.
#[tokio::test]
async fn a_group_names_at_most_twenty_missing_members_and_counts_the_rest() {
    // A group of U1's via and 25 members KiCad lists nowhere.
    let missing: Vec<String> = (1..=25)
        .map(|n| format!("65300000-0000-4000-8000-{n:012}"))
        .collect();
    let mut kicad = Kicad::board();
    let mut items = vec![Kiid {
        value: U1_VIA.into(),
    }];
    items.extend(missing.iter().map(|id| Kiid { value: id.clone() }));
    kicad.groups.push(pack_any(
        &Group {
            id: Some(Kiid {
                value: "65300000-0000-4000-8000-0000000000f1".into(),
            }),
            name: "MANY".into(),
            items,
            ..Default::default()
        },
        "kiapi.board.types.Group",
    ));
    let scene = Scene::new(kicad).await;
    let body = scene.query(json!({"region": region(U1_BLOCK)})).await;
    let many = &body["groups"][0];
    assert_eq!(many["missing_count"], 25);
    assert_eq!(many["missing_shown"], 20);
    assert_eq!(many["missing_truncated"], true);
    let named: Vec<&str> = many["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["uuid"].as_str().unwrap())
        .collect();
    assert_eq!(named, missing[..20]);
    assert_eq!(many["missing"][0]["reason"], "unread");
}

/// The groups are read under `kinds` too, so a KiCad that will not list them
/// fails the read: classified `handler_error`, captured once.
#[tokio::test]
async fn a_group_read_that_fails_under_kinds_fails_the_call() {
    let scene = Scene::refusing(Kicad::board(), vec![Kot::KotPcbGenerator, Kot::KotPcbGroup]).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    let (error, body) = scene
        .call(json!({"region": region(U1_BLOCK), "kinds": ["track"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
    assert_eq!(reporter.captured().len(), 1, "{body}");
}

/// An OK reply to the group request without KiCad's `GetItemsResponse` does
/// not show that an item is in no group: the call fails, with `kinds` and
/// without, rather than answer `group: null` or `complete: true`.
#[tokio::test]
async fn a_group_reply_without_its_response_fails_the_call() {
    let mut kicad = Kicad::board();
    kicad.groups_unanswered = true;
    let scene = Scene::new(kicad).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    for args in [
        json!({"region": region(U1_BLOCK)}),
        json!({"region": region(U1_BLOCK), "kinds": ["track"]}),
    ] {
        let (error, body) = scene.call(args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
    }
    assert_eq!(reporter.captured().len(), 2);
}

#[tokio::test]
async fn a_class_the_kinds_leave_unread_is_named_unread() {
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(json!({"region": region([111.5, 96.5, 116.5, 100.5]), "kinds": ["track"]}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [THREE_TRACK_A, THREE_TRACK_B]);
    assert_eq!(
        group(&body, THREE)["missing"],
        json!([{"uuid": THREE_VIA, "class": null, "reason": "unread"}])
    );
    assert_eq!(body["complete"], false);
}

/// KiCad cannot hold a group inside itself (`common/eda_group.cpp:65-74`, 10.0.8),
/// but the answer must still end and stand if a list says so: each walk over
/// the groups stops at a group it has seen. A group that holds itself, and
/// two that hold each other, each over U1's track, which no group holds.
#[tokio::test]
async fn a_group_inside_itself_ends_every_walk_and_the_answer_stands() {
    let (a, b) = (
        "65300000-0000-4000-8000-0000000000a1",
        "65300000-0000-4000-8000-0000000000b1",
    );
    let group_of = |uuid: &str, members: &[&str]| {
        pack_any(
            &Group {
                id: Some(Kiid { value: uuid.into() }),
                name: "ADDED".into(),
                items: members
                    .iter()
                    .map(|member| Kiid {
                        value: (*member).into(),
                    })
                    .collect(),
                ..Default::default()
            },
            "kiapi.board.types.Group",
        )
    };
    for (groups, held_by) in [
        (vec![group_of(a, &[a, U1_TRACK])], [(a, a)].as_slice()),
        (
            vec![group_of(a, &[b, U1_TRACK]), group_of(b, &[a])],
            [(a, b), (b, a)].as_slice(),
        ),
    ] {
        let mut kicad = Kicad::board();
        kicad.groups.extend(groups);
        let scene = Scene::new(kicad).await;
        for expand in [false, true] {
            let body = scene
                .query(json!({"region": region(U1_BLOCK), "expand_groups": expand}))
                .await;
            assert_eq!(uuids(&body, "tracks"), [U1_TRACK], "{body}");
            assert_eq!(body["tracks"][0]["group"], a, "{body}");
            let ids = group_uuids(&body);
            for (id, holder) in held_by {
                assert!(ids.contains(&id.to_string()), "{body}");
                assert_eq!(group(&body, id)["group"], *holder, "{body}");
                assert_eq!(group(&body, id)["whole"], true, "{body}");
            }
        }
    }
}

#[tokio::test]
async fn naming_the_kinds_reads_only_those_classes_and_the_groups_and_a_filter_is_never_complete() {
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
    // The pattern's member track shows no group: KiCad lists only
    // `board->Groups()`, so the pattern holds it where no list says so.
    let track = body["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|track| track["uuid"] == U1_TRACK)
        .unwrap_or_else(|| panic!("no U1 track in {body}"));
    assert_eq!(track["group"], Value::Null, "{track}");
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

/// Each refusal, served with a recording capture hook, keeps
/// its kind and adds no report: an argument refused before KiCad is asked, a
/// layer the board does not have, an `expand_groups` that is not a boolean, and a
/// board that changes while it is read.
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
            concat!(
                "the board has no layer In1.Cu: its layers are F.Cu, B.Cu, B.Adhes, F.Adhes, ",
                "B.Paste, F.Paste, B.SilkS, F.SilkS, B.Mask, F.Mask, Dwgs.User, Cmts.User, ",
                "Eco1.User, Eco2.User, Edge.Cuts, Margin, B.CrtYd, F.CrtYd, B.Fab, F.Fab, ",
                "User.1, User.2, User.3, User.4"
            ),
        ),
        (
            Kicad::board(),
            json!({"region": region(U1_BLOCK), "kinds": ["pad"]}),
            "invalid_argument",
            "\"pad\" is not one of \"footprint\", \"via\" or 6 other candidates",
        ),
        (
            Kicad::board(),
            json!({"region": region(U1_BLOCK), "expand_groups": "yes"}),
            "invalid_argument",
            "Argument 'expand_groups' is invalid: \"yes\" is not of type \"boolean\"",
        ),
        (
            changing,
            json!({"region": region(U1_BLOCK)}),
            "conflict",
            "changed while its items were read; nothing was listed",
        ),
    ] {
        let scene = Scene::new(kicad).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (error, body) = scene.call(args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(body["message"].as_str().unwrap().contains(says), "{body}");
        assert!(reporter.captured().is_empty(), "{body}");
    }
}

#[tokio::test]
async fn the_same_query_gives_the_same_answer_and_only_reads() {
    let scene = Scene::new(Kicad::board()).await;
    let args = json!({"region": region([80.0, 80.0, 162.0, 142.0]), "match": "intersecting"});
    let first = scene.query(args.clone()).await;
    let second = scene.query(args).await;
    assert_eq!(first, second);
    assert_eq!(first["total"], 3 + 8 + 9 + 3 + 4 + 2 + 7 + 1 + 11);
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

/// A reference is named once, though a match and an expanded row both hold it.
/// The footprints and their group are the test's, which KiCad never saw: the
/// fixture holds no reference twice.
#[tokio::test]
async fn a_duplicate_reference_is_named_once_across_matches_and_expanded_rows() {
    let mut kicad = Kicad::board();
    let at = kicad
        .items
        .iter()
        .position(|any| item_id(any) == R1)
        .unwrap();
    let r1 = FootprintInstance::decode(kicad.items[at].value.as_slice()).unwrap();
    // Footprints the test adds, each 20 mm right of the last, in one group:
    // R1 and R9 twice, the first of each pair inside the region.
    let held: Vec<(String, f64, &str)> = [(1.0, "R1"), (2.0, "R9"), (3.0, "R1"), (4.0, "R9")]
        .into_iter()
        .enumerate()
        .map(|(n, (steps, reference))| {
            (
                format!("65300000-0000-4000-8000-00000000000{n}"),
                steps,
                reference,
            )
        })
        .collect();
    for (id, steps, reference) in &held {
        let mut footprint = r1.clone();
        footprint.id = Some(Kiid { value: id.clone() });
        let position = footprint.position.as_mut().unwrap();
        position.x_nm += (steps * 20_000_000.0) as i64;
        let text = footprint.reference_field.as_mut().unwrap().text.as_mut();
        text.unwrap().text.as_mut().unwrap().text = (*reference).into();
        kicad.items.push(pack_any(&footprint, FOOTPRINT));
        kicad
            .boxes
            .insert(id.clone(), [93.775 + steps * 20.0, 89.34, 2.45, 1.135]);
    }
    kicad.groups.push(pack_any(
        &Group {
            id: Some(Kiid {
                value: "65300000-0000-4000-8000-0000000000e1".into(),
            }),
            name: "TWINS".into(),
            items: held
                .iter()
                .map(|(id, _, _)| Kiid { value: id.clone() })
                .collect(),
            ..Default::default()
        },
        "kiapi.board.types.Group",
    ));
    let scene = Scene::new(kicad).await;
    let body = scene
        .query(json!({"region": region([113.0, 89.0, 137.0, 91.0]),
            "kinds": ["footprint"], "expand_groups": true}))
        .await;
    assert_eq!(body["footprints"].as_array().unwrap().len(), 4, "{body}");
    assert_eq!(body["duplicate_references"], json!(["R1", "R9"]));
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
        (
            json!({"region": at, "expand_groups": "yes"}),
            "expand_groups",
        ),
        (json!({"region": at, "limit": -1}), "limit"),
        // The schema refuses a null for each typed argument; so does the handler.
        (json!({"region": at, "match": null}), "match"),
        (json!({"region": at, "kinds": null}), "kinds"),
        (json!({"region": at, "nets": null}), "nets"),
        (json!({"region": at, "layers": null}), "layers"),
        (json!({"region": at, "references": null}), "references"),
        (json!({"region": at, "geometry": null}), "geometry"),
        (
            json!({"region": at, "expand_groups": null}),
            "expand_groups",
        ),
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
        json!({"uuid": ZONE_GND, "group": null, "kind": "copper", "name": "ZONE_GND", "net": "GND",
            "layers": ["F.Cu"], "locked": false})
    );
    assert_eq!(body["zones"][0]["layers"], json!(["F.Cu", "B.Cu"]));
    // KiCad's message carries no zone's lock; the board text does.
    assert_eq!(body["zones"][2]["locked"], true);
    assert_eq!(body["zones"][5]["locked"], false);
    // A rule area is a zone of its own kind, and has no net.
    assert_eq!(
        body["zones"][4],
        json!({"uuid": RULE_AREA, "group": null, "kind": "rule_area", "name": "RULE_AREA",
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
/// them, triggering issue capture once.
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
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (error, body) = scene
            .call(json!({"region": region([110.0, 108.0, 130.0, 126.0])}))
            .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(id) && message.contains(says), "{body}");
        {
            assert_eq!(reporter.captured().len(), 1, "{body}");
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
                    |(x, y)| copperpour_ipc::proto::kiapi::common::types::PolyLineNode {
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
    use copperpour_ipc::proto::kiapi::common::types::{ArcStartMidEnd, PolyLineNode};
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
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-tools-pcb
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

/// Every UUID a body lists, across all its kinds.
fn listed(body: &Value) -> Vec<String> {
    let mut all = Vec::new();
    for key in [
        "footprints",
        "vias",
        "tracks",
        "arcs",
        "zones",
        "texts",
        "text_boxes",
        "graphics",
    ] {
        all.extend(uuids(body, key));
    }
    all
}

/// Change the graphic `id` of the double's board, as KiCad never wrote it.
fn change_graphic(kicad: &mut Kicad, id: &str, change: impl FnOnce(&mut BoardGraphicShape)) {
    let at = kicad
        .items
        .iter()
        .position(|any| {
            any_type_name(any) == GRAPHIC
                && BoardGraphicShape::decode(any.value.as_slice())
                    .unwrap()
                    .id
                    .is_some_and(|held| held.value == id)
        })
        .unwrap();
    let mut graphic = BoardGraphicShape::decode(kicad.items[at].value.as_slice()).unwrap();
    change(&mut graphic);
    kicad.items[at] = pack_any(&graphic, GRAPHIC);
}

/// A graphic query on the query board, intersecting.
fn crossing(area: [f64; 4]) -> Value {
    json!({"region": region(area), "kinds": ["graphic"], "match": "intersecting"})
}

#[tokio::test]
async fn texts_are_listed_with_their_text_anchor_and_angle_and_their_lock() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([79.0, 79.0, 163.0, 143.0]);
    let body = scene
        .query(json!({"region": board, "kinds": ["text", "text_box"]}))
        .await;
    assert_eq!(uuids(&body, "texts"), TEXTS);
    assert_eq!(uuids(&body, "text_boxes"), [TEXT_BOX]);
    assert_eq!(
        body["texts"][2],
        json!({"uuid": TEXT_LEFT_30, "group": null, "layer": "F.SilkS", "text": "LEFT 30", "x": 87.0,
            "y": 104.0, "rotation": 30.0, "locked": false})
    );
    assert_eq!(body["texts"][1]["text"], "LINE 1\nLINE 2");
    assert_eq!(body["texts"][3]["locked"], true);
    assert_eq!(body["texts"][4]["layer"], "B.SilkS");
    assert_eq!(
        body["text_boxes"][0],
        json!({"uuid": TEXT_BOX, "group": null, "layer": "F.SilkS", "text": "TEXT BOX", "rotation": 0.0,
            "top_left": {"x": 84.0, "y": 130.0}, "bottom_right": {"x": 94.0, "y": 134.0},
            "locked": false})
    );
    assert_eq!(body["total"], 8);
    assert_eq!(body["not_covered"], Value::Null);
}

#[tokio::test]
async fn a_text_is_held_by_kicads_box_of_it_turned_not_by_its_anchor() {
    let scene = Scene::new(Kicad::board()).await;
    let texts = |r: [f64; 4], matching: &str| json!({"region": region(r), "kinds": ["text"], "match": matching});
    // text_left_30 is anchored at (87, 104) mm and turned 30°: KiCad's box
    // of it spans (86.576, 99.560) to (93.841, 104.735) mm. A region about
    // its anchor holds the anchor, not the box.
    let anchor = [86.9, 103.9, 87.1, 104.1];
    let body = scene.query(texts(anchor, "contained")).await;
    assert_eq!(uuids(&body, "texts"), Vec::<String>::new());
    assert_eq!(body["crossing_count"], 1);
    let body = scene.query(texts(anchor, "intersecting")).await;
    assert_eq!(uuids(&body, "texts"), [TEXT_LEFT_30]);
    assert_eq!(body["texts"][0]["relation"], "crossing");
    // A region in the box's corner far from the anchor meets the box only;
    // an oblique text can be listed for it, as a footprint is.
    let corner = [93.5, 104.4, 93.8, 104.7];
    let body = scene.query(texts(corner, "intersecting")).await;
    assert_eq!(uuids(&body, "texts"), [TEXT_LEFT_30]);
    // A region holding the whole box holds the text.
    let whole = [86.5, 99.5, 94.0, 104.8];
    let body = scene.query(texts(whole, "contained")).await;
    assert_eq!(uuids(&body, "texts"), [TEXT_LEFT_30]);
    assert_eq!(body["texts"][0].get("relation"), None);
}

#[tokio::test]
async fn a_segment_graphic_is_its_stroke_not_its_box() {
    let scene = Scene::new(Kicad::board()).await;
    let graphics = |r: [f64; 4], matching: &str| json!({"region": region(r), "kinds": ["graphic"], "match": matching});
    // graphic_segment runs from (152, 85) to (156.5, 86.25) mm, 0.15 mm wide.
    // KiCad's box of it reaches (151.925, 86.325) mm; a region in that
    // corner, a millimetre from the segment, does not meet it.
    let body = scene
        .query(graphics([151.9, 86.0, 152.1, 86.4], "intersecting"))
        .await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // Held whole with its round ends.
    let body = scene
        .query(graphics([151.9, 84.9, 156.6, 86.4], "contained"))
        .await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_SEGMENT]);
    let body = scene
        .query(graphics([151.95, 84.9, 156.6, 86.4], "contained"))
        .await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    assert_eq!(body["crossing_count"], 1);
    assert_eq!(body["not_covered"], Value::Null);
}

#[tokio::test]
async fn graphic_arcs_and_curves_are_their_stroke() {
    let scene = Scene::new(Kicad::board()).await;
    let graphics =
        |r: [f64; 4]| json!({"region": region(r), "kinds": ["graphic"], "match": "intersecting"});
    // graphic_arc runs from (152, 101) through (154, 100) to (156, 101) mm.
    // A region between the arc and its chord lies inside KiCad's box of it
    // and meets no stroke; one across the top of the arc meets it.
    let body = scene.query(graphics([153.5, 100.5, 154.5, 101.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene.query(graphics([153.5, 99.5, 154.5, 100.05])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_ARC]);
    // graphic_bezier leaves (152, 117) by the controls (153, 114) and
    // (156, 120) and reaches no further than y 116.14 mm and 117.87 mm. A
    // region on its control point meets the control polygon, not the curve.
    let body = scene.query(graphics([152.9, 113.5, 153.1, 114.2])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // A region below its first lobe lies inside KiCad's box of it.
    let body = scene.query(graphics([153.0, 116.5, 153.4, 117.5])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // The curve passes (153.332, 116.244) mm.
    let body = scene.query(graphics([153.0, 116.0, 153.4, 116.3])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_BEZIER]);
    // Whole, with its stroke.
    let body = scene
        .query(json!({"region": region([151.9, 116.0, 157.1, 118.0]), "kinds": ["graphic"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_BEZIER]);
}

/// The board's curve flattens to many chords; this one, built here, to one,
/// whose middle lies 99.75 nm off it: the chord widened by the chord error,
/// 100 nm, covers the curve. A region whose edge lies 99 nm past the chord's
/// stroke touches the curve's, 101 nm does not.
#[tokio::test]
async fn a_bezier_curve_is_its_chords_widened_by_the_chord_error() {
    let mut kicad = Kicad::board();
    change_graphic(&mut kicad, GRAPHIC_BEZIER, |graphic| {
        let shape = graphic.shape.as_mut().unwrap();
        let point = |x: i64, y: i64| Some(Vector2 { x_nm: x, y_nm: y });
        shape.geometry = Some(Geometry::Bezier(GraphicBezierAttributes {
            start: point(150_000_000, 50_000_000),
            control1: point(150_333_333, 50_000_133),
            control2: point(150_666_667, 50_000_133),
            end: point(151_000_000, 50_000_000),
        }));
        let stroke = shape.attributes.as_mut().unwrap().stroke.as_mut().unwrap();
        stroke.width = Some(Distance { value_nm: 150_000 });
    });
    let scene = Scene::new(kicad).await;
    // The stroke's half width is 75 000 nm.
    let past = |nm: f64| crossing([150.4, 50.075 + nm / 1e6, 150.6, 50.6]);
    let body = scene.query(past(99.0)).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_BEZIER], "{body}");
    let body = scene.query(past(101.0)).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
}

#[tokio::test]
async fn an_unfilled_rectangle_is_its_outline_alone() {
    let scene = Scene::new(Kicad::board()).await;
    let graphics =
        |r: [f64; 4]| json!({"region": region(r), "kinds": ["graphic"], "match": "intersecting"});
    // graphic_rectangle spans (152, 89) to (158, 92) mm, 0.15 mm wide. A
    // region wholly inside it meets nothing.
    let body = scene.query(graphics([153.0, 90.0, 157.0, 91.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // Its top edge is at y 89 mm; its stroke reaches 88.925 mm.
    let body = scene.query(graphics([153.0, 88.5, 157.0, 88.9])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene.query(graphics([153.0, 88.5, 157.0, 88.95])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_RECTANGLE]);
    assert_eq!(body["graphics"][0]["relation"], "crossing");
    // graphic_rounded_rectangle spans (152, 94) to (158, 98) mm with 0.8 mm
    // corners: a region in the corner a square outline would reach is clear
    // of it; one across its left edge is not.
    let body = scene.query(graphics([151.5, 93.5, 152.1, 94.1])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene.query(graphics([151.5, 95.0, 152.1, 95.5])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_ROUNDED]);
    // Held whole, by its outline and its stroke.
    let body = scene
        .query(json!({"region": region([151.9, 88.9, 158.1, 92.1]), "kinds": ["graphic"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_RECTANGLE]);
}

#[tokio::test]
async fn a_filled_circle_and_polygon_are_their_area() {
    let scene = Scene::new(Kicad::board()).await;
    let graphics =
        |r: [f64; 4]| json!({"region": region(r), "kinds": ["graphic"], "match": "intersecting"});
    // graphic_circle is filled, centre (154, 105) mm, radius 1.5 mm.
    let body = scene.query(graphics([153.9, 104.9, 154.1, 105.1])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_CIRCLE]);
    assert_eq!(body["graphics"][0]["relation"], "crossing");
    // graphic_polygon is filled, five corners from (152, 108) to (158, 113).
    let body = scene.query(graphics([154.5, 109.5, 155.5, 110.5])).await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_POLYGON]);
    // Outside its slanted edge, in KiCad's box, it meets nothing.
    let body = scene.query(graphics([157.8, 112.5, 158.0, 112.9])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene
        .query(json!({"region": region([151.9, 107.9, 158.1, 113.1]), "kinds": ["graphic"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_POLYGON]);
}

#[tokio::test]
async fn an_unfilled_circle_and_polygon_are_their_outline_alone() {
    let scene = Scene::new(Kicad::query_board()).await;
    // The circle is centred (110, 100) mm, radius 5, 0.2 mm wide: a region in
    // its hole meets nothing, one across its ring does, and one holding it
    // all holds it.
    let body = scene.query(crossing([109.0, 99.0, 111.0, 101.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene.query(crossing([109.5, 94.5, 110.5, 95.2])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_CIRCLE]);
    assert_eq!(body["graphics"][0]["relation"], "crossing");
    let body = scene
        .query(json!({"region": region([104.8, 94.8, 115.2, 105.2]), "kinds": ["graphic"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [Q_CIRCLE]);
    // The pentagon, (120, 95) to (132, 100) to (125, 105) to (120, 102) mm:
    // inside it nothing is met, across its top edge the outline is.
    let body = scene.query(crossing([124.0, 98.0, 126.0, 100.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    let body = scene.query(crossing([124.0, 94.5, 126.0, 95.5])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_PENTAGON]);
}

#[tokio::test]
async fn a_filled_rounded_rectangle_is_its_area_with_round_corners() {
    let scene = Scene::new(Kicad::query_board()).await;
    // (140, 95) to (150, 105) mm, corners of 3 mm, filled: its area meets a
    // region inside it; the square corner a plain rectangle would have lies
    // 1.24 mm off the arc.
    let body = scene.query(crossing([144.0, 99.0, 146.0, 101.0])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ROUNDED]);
    let body = scene.query(crossing([139.7, 94.7, 140.3, 95.3])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // The corner arc is flattened to chords within 100 nm of it, whose
    // widening covers the arc: on the diagonal, where a chord's middle lies
    // 98 nm inside it, a region whose corner is 50 nm inside the stroke
    // touches the shape and one 50 nm outside it does not.
    let diagonal = |from_centre_mm: f64| {
        let reach = from_centre_mm / 2.0_f64.sqrt();
        let (x, y) = (143.0 - reach, 98.0 - reach);
        crossing([x - 1.0, y - 1.0, x, y])
    };
    let body = scene.query(diagonal(3.1 - 0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ROUNDED], "{body}");
    let body = scene.query(diagonal(3.1 + 0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
}

#[tokio::test]
async fn a_rounded_rectangles_radius_is_held_to_half_its_shorter_side() {
    // KiCad holds the radius to half the shorter side (`SetCornerRadius`), so
    // the 8 mm built here on this 10 mm square gives the circle of radius 5 mm.
    let mut kicad = Kicad::query_board();
    change_graphic(&mut kicad, Q_ROUNDED, |graphic| {
        let Some(Geometry::Rectangle(rectangle)) =
            graphic.shape.as_mut().unwrap().geometry.as_mut()
        else {
            panic!("not a rectangle")
        };
        rectangle.corner_radius = Some(Distance {
            value_nm: 8_000_000,
        });
    });
    let scene = Scene::new(kicad).await;
    let body = scene.query(crossing([139.7, 94.7, 140.3, 95.3])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
    // The middle of its left side, where the circle touches the box.
    let body = scene.query(crossing([139.8, 99.8, 140.0, 100.2])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ROUNDED], "{body}");
}

#[tokio::test]
async fn a_hatched_shape_counts_as_filled_though_the_api_sends_it_unfilled() {
    let scene = Scene::new(Kicad::query_board()).await;
    // The board text gives the rectangle `(fill hatch)`; KiCad sends it
    // unfilled. Its own shape counts a hatch as solid, so a region inside
    // meets it, where one inside the unfilled pentagon does not.
    let rectangle = commands::GetItemsResponse::decode(QUERY_ITEMS[0])
        .unwrap()
        .items
        .iter()
        .map(|any| BoardGraphicShape::decode(any.value.as_slice()).unwrap())
        .find(|graphic| graphic.id.as_ref().is_some_and(|id| id.value == Q_HATCHED))
        .unwrap();
    let fill = rectangle.shape.unwrap().attributes.unwrap().fill.unwrap();
    assert_eq!(fill.fill_type, GraphicFillType::GftUnfilled as i32);
    let body = scene.query(crossing([164.0, 99.0, 166.0, 101.0])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_HATCHED]);
    let body = scene
        .query(
            json!({"region": region([159.0, 94.0, 171.0, 106.0]), "kinds": ["graphic"],
            "geometry": true}),
        )
        .await;
    assert_eq!(body["graphics"][0]["filled"], true, "{body}");
    // The plain rectangle of the other board is unfilled, and says so.
    let scene = Scene::new(Kicad::board()).await;
    let body = scene
        .query(
            json!({"region": region([151.9, 88.9, 158.1, 92.1]), "kinds": ["graphic"],
            "geometry": true}),
        )
        .await;
    assert_eq!(body["graphics"][0]["filled"], false, "{body}");
}

/// A board text that does not parse cannot say which graphics are hatched,
/// and a hatch missed would change the answer, so the graphic read fails.
#[tokio::test]
async fn a_board_text_that_does_not_parse_fails_a_graphic_read() {
    let mut kicad = Kicad::board();
    kicad.texts = vec!["(kicad_pcb (version".to_string()];
    graphic_read_fails(kicad, "the board text could not be read").await;
}

#[tokio::test]
async fn a_polygon_with_an_arc_node_is_read_along_its_arc() {
    let scene = Scene::new(Kicad::query_board()).await;
    // The polygon (180, 95), arc (185, 95) by (190, 100) to (185, 105),
    // (180, 105) mm is unfilled. A region on the arc, 188.54 mm, 96.46 mm,
    // meets it; read with the arc's middle as a corner the outline would pass
    // 1.5 mm from there.
    let body = scene.query(crossing([188.3, 96.2, 188.8, 96.7])).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ARC_POLYGON], "{body}");
    // Inside its area, unfilled, it meets nothing.
    let body = scene.query(crossing([186.0, 98.0, 187.0, 99.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
    // The arc is flattened to chords within 100 nm of it, and the ring that
    // holds it widened by the same: at the apex, (190, 100) mm, a chord's
    // middle lies 99 nm inside the arc, and a region 50 nm inside the
    // stroke's edge, 0.1 mm past it, touches the shape; 50 nm outside it does
    // not.
    let apex = |past_mm: f64| crossing([190.1 + past_mm, 99.5, 191.0, 100.5]);
    let body = scene.query(apex(-0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ARC_POLYGON], "{body}");
    let body = scene.query(apex(0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
    // The ring held an arc, so its straight sides are widened by the chord
    // error too: a region 50 nm short of the stroke on the top side meets it,
    // 150 nm short does not; the pentagon, whose ring held none, is met by
    // neither.
    let widths = scene
        .query(
            json!({"region": region([119.0, 94.0, 191.0, 106.0]), "kinds": ["graphic"],
            "geometry": true}),
        )
        .await;
    let width = |id: &str| {
        let rows = widths["graphics"].as_array().unwrap();
        rows.iter().find(|row| row["uuid"] == id).unwrap()["width"]
            .as_f64()
            .unwrap()
    };
    let short = |top: f64, width: f64, by_mm: f64| {
        crossing([181.0, top - 2.0, 182.0, top - width / 2.0 - by_mm])
    };
    let arc_width = width(Q_ARC_POLYGON);
    let body = scene.query(short(95.0, arc_width, 0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), [Q_ARC_POLYGON], "{body}");
    let body = scene.query(short(95.0, arc_width, 0.00015)).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
    let pentagon =
        |by_mm: f64| crossing([123.0, 93.0, 124.0, 95.0 - width(Q_PENTAGON) / 2.0 - by_mm]);
    let body = scene.query(pentagon(0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
    let body = scene.query(pentagon(-0.00005)).await;
    assert_eq!(uuids(&body, "graphics"), [Q_PENTAGON], "{body}");
}

#[tokio::test]
async fn nets_select_copper_graphics_by_layer_and_leave_everything_else_out() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([79.0, 79.0, 163.0, 143.0]);
    let body = scene
        .query(json!({"region": board, "nets": ["COPPER_GRAPHIC"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_COPPER]);
    assert_eq!(body["graphics"][0]["net"], "COPPER_GRAPHIC");
    assert_eq!(body["graphics"][0]["layer"], "F.Cu");
    assert_eq!(uuids(&body, "texts"), Vec::<String>::new());
    assert_eq!(uuids(&body, "text_boxes"), Vec::<String>::new());
    // Another net leaves the copper graphic and every silk one out.
    let body = scene
        .query(json!({"region": board, "nets": ["R1_PAD1"], "kinds": ["graphic", "text"]}))
        .await;
    assert_eq!(listed(&body), Vec::<String>::new());
    // A graphic off copper has no net: no row carries one.
    let body = scene
        .query(json!({"region": board, "kinds": ["graphic"]}))
        .await;
    for row in body["graphics"].as_array().unwrap() {
        let copper = row["layer"] == "F.Cu";
        assert_eq!(row.get("net").is_some(), copper, "{row}");
    }
    // A reference names footprints only.
    let body = scene
        .query(json!({"region": board, "references": ["R2"]}))
        .await;
    assert_eq!(listed(&body), [R2]);
}

#[tokio::test]
async fn a_copper_graphic_on_no_net_is_matched_by_the_empty_net() {
    let scene = Scene::new(Kicad::query_board()).await;
    let board = region([90.0, 80.0, 200.0, 150.0]);
    // The segment on F.Cu has no net; every other graphic lies off copper.
    let body = scene
        .query(json!({"region": board, "kinds": ["graphic"], "nets": [""]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), [Q_COPPER_SEGMENT]);
    assert_eq!(body["graphics"][0]["net"], "");
    let body = scene
        .query(json!({"region": board, "kinds": ["graphic"], "nets": ["GND"]}))
        .await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new());
    // The track beside it is on no net either.
    let body = scene.query(json!({"region": board, "nets": [""]})).await;
    assert_eq!(listed(&body), [Q_TRACK, Q_COPPER_SEGMENT]);
}

#[tokio::test]
async fn a_layer_the_board_has_selects_each_kind_by_its_own_layer() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([79.0, 79.0, 163.0, 143.0]);
    // Silk graphics and texts only: a footprint is on F.Cu, a via spans the
    // copper layers.
    let body = scene
        .query(json!({"region": board, "layers": ["F.SilkS"]}))
        .await;
    assert_eq!(
        listed(&body),
        [
            TEXT_KNOCKOUT,
            TEXT_MULTILINE,
            TEXT_LEFT_30,
            TEXT_LOCKED,
            TEXT_CENTRED,
            TEXT_GROUPED,
            TEXT_BOX,
            GRAPHIC_ARC,
            GRAPHIC_POLYGON,
            GRAPHIC_GROUPED,
            GRAPHIC_SEGMENT,
            GRAPHIC_BEZIER,
            GRAPHIC_RECTANGLE,
            GRAPHIC_LOCKED,
            GRAPHIC_ROUNDED,
            GRAPHIC_CIRCLE,
        ]
        .map(str::to_string)
    );
    let body = scene
        .query(json!({"region": board, "layers": ["B.SilkS"]}))
        .await;
    assert_eq!(listed(&body), [TEXT_MIRRORED]);
    // An Edge.Cuts graphic is listed like any other, by its layer.
    let body = scene
        .query(json!({"region": board, "layers": ["Edge.Cuts"]}))
        .await;
    assert_eq!(listed(&body), [EDGE_CUTS]);
    // A copper layer still matches a copper graphic.
    let body = scene
        .query(json!({"region": board, "layers": ["F.Cu"], "kinds": ["graphic"]}))
        .await;
    assert_eq!(listed(&body), [GRAPHIC_COPPER]);
}

#[tokio::test]
async fn layers_reach_a_graphical_zone_on_a_layer_that_is_not_copper() {
    let mut kicad = Kicad::board();
    kicad.items.extend(
        commands::GetItemsResponse::decode(GRAPHICAL_ZONE)
            .unwrap()
            .items,
    );
    let scene = Scene::new(kicad).await;
    let body = scene
        .query(
            json!({"region": region([79.0, 79.0, 163.0, 143.0]), "kinds": ["zone"],
            "layers": ["F.SilkS"]}),
        )
        .await;
    assert_eq!(
        uuids(&body, "zones"),
        ["6dfd90bb-41a5-402e-8389-0d1e1490fe66"]
    );
    assert_eq!(body["zones"][0]["kind"], "graphical");
}

#[tokio::test]
async fn the_dimension_and_the_points_stay_counted_and_are_never_listed() {
    let scene = Scene::new(Kicad::query_board()).await;
    // Everything of the board lies in this region.
    let body = scene
        .query(json!({"region": region([90.0, 80.0, 200.0, 150.0])}))
        .await;
    assert_eq!(uuids(&body, "graphics").len(), 7, "{body}");
    assert_eq!(uuids(&body, "tracks"), [Q_TRACK]);
    assert_eq!(body["not_covered"], json!({"dimensions": 1, "points": 2}));
    assert_eq!(body["complete"], false);
    // A point in a group, a track of it crossing the region's edge: the
    // point's box lies inside.
    let near = region([109.0, 134.0, 111.0, 136.0]);
    let body = scene.query(json!({"region": near})).await;
    assert_eq!(body["not_covered"], json!({"points": 1}));
    assert_eq!(body["groups"], json!([]));
    assert_eq!(body["total"], 0);
    assert_eq!(body["crossing_count"], 1);
    let body = scene
        .query(json!({"region": region([149.0, 134.0, 151.0, 136.0])}))
        .await;
    assert_eq!(body["not_covered"], json!({"points": 1}));
    // The dimension's box, (99.9, 120.4) to (170.1, 141.1) mm, encloses this
    // region, which none of its lines meet: under intersecting it is counted,
    // under contained it is not.
    let inside = region([120.0, 125.0, 130.0, 130.0]);
    let body = scene
        .query(json!({"region": inside, "match": "intersecting"}))
        .await;
    assert_eq!(body["not_covered"], json!({"dimensions": 1}));
    assert_eq!(body["total"], 0);
    let body = scene.query(json!({"region": inside})).await;
    assert_eq!(body["not_covered"], json!({}));
    // Naming the kinds counts nothing.
    let body = scene
        .query(json!({"region": near, "kinds": ["graphic", "track"]}))
        .await;
    assert_eq!(body["not_covered"], Value::Null);
}

#[tokio::test]
async fn a_kicad_that_will_not_list_points_leaves_them_unavailable() {
    // A KiCad that declines the class.
    let scene = Scene::refusing(
        Kicad::query_board(),
        vec![Kot::KotPcbGenerator, Kot::KotPcbPoint],
    )
    .await;
    let body = scene
        .query(json!({"region": region([90.0, 80.0, 200.0, 150.0])}))
        .await;
    let unavailable = body["unavailable"].as_array().unwrap();
    assert_eq!(unavailable.len(), 1, "{body}");
    assert_eq!(unavailable[0]["class"], "points");
    assert_eq!(unavailable[0]["reason"], "refused");
    assert_eq!(body["not_covered"], json!({"dimensions": 1}));
    assert_eq!(body["complete"], false);
}

/// The query board's group holds a board point and a track, KiCad's own
/// capture: the point is a class this answer counts and never lists, so a
/// region over both leaves the group not whole, and a KiCad that will not list
/// points leaves it unread.
#[tokio::test]
async fn a_board_point_in_a_group_is_a_member_this_answer_does_not_list() {
    let scene = Scene::new(Kicad::query_board()).await;
    let body = scene
        .query(json!({"region": region([104.0, 134.0, 121.0, 136.0])}))
        .await;
    assert_eq!(uuids(&body, "tracks"), [Q_TRACK]);
    assert_eq!(body["tracks"][0]["group"], Q_GROUP);
    assert_eq!(body["not_covered"], json!({"points": 1}));
    let held = group(&body, Q_GROUP);
    assert_eq!(held["whole"], false);
    assert_eq!(
        held["missing"],
        json!([{"uuid": Q_POINT_GROUPED, "class": "points", "reason": "not_listed"}])
    );
    assert_eq!(body["complete"], false);
    let scene = Scene::refusing(
        Kicad::query_board(),
        vec![Kot::KotPcbGenerator, Kot::KotPcbPoint],
    )
    .await;
    let body = scene
        .query(json!({"region": region([104.0, 134.0, 121.0, 136.0])}))
        .await;
    assert_eq!(
        group(&body, Q_GROUP)["missing"],
        json!([{"uuid": Q_POINT_GROUPED, "class": null, "reason": "unread"}])
    );
}

#[tokio::test]
async fn nothing_listed_stays_not_covered_and_a_region_over_the_whole_board_is_complete() {
    let scene = Scene::new(Kicad::board()).await;
    // Everything on the board lies in this region, text, text box,
    // graphics and zones included.
    let body = scene
        .query(json!({"region": region([79.0, 79.0, 163.0, 143.0])}))
        .await;
    assert_eq!(body["not_covered"], json!({}), "{body}");
    assert_eq!(body["complete"], true, "{body}");
}

#[tokio::test]
async fn texts_then_text_boxes_then_graphics_by_uuid_and_a_limit_cuts_them_first() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([79.0, 79.0, 163.0, 143.0]);
    let body = scene
        .query(json!({"region": board, "kinds": ["graphic", "text", "text_box"]}))
        .await;
    // One tool call reads the board text, the three kinds in one request, the
    // groups in another, every box in one request, and the board text again.
    let sent = scene.sent();
    assert_eq!(
        sent,
        [
            "SaveDocumentToString",
            "GetItems",
            "GetItems",
            "GetBoundingBox",
            "SaveDocumentToString"
        ]
    );
    let bytes = serde_json::to_vec(&body).unwrap().len();
    eprintln!(
        "texts and graphics block: {} KiCad requests, {bytes} response bytes",
        sent.len()
    );
    // The kinds are asked for in the order their lists come, whatever order
    // the call names them in.
    let asked = scene.kicad.lock().unwrap().asked[0].clone();
    assert_eq!(
        asked,
        [Kot::KotPcbText, Kot::KotPcbTextbox, Kot::KotPcbShape].map(|kot| kot as i32)
    );
    assert_eq!(uuids(&body, "texts"), TEXTS);
    assert_eq!(uuids(&body, "text_boxes"), [TEXT_BOX]);
    assert_eq!(
        uuids(&body, "graphics"),
        [
            GRAPHIC_ARC,
            GRAPHIC_COPPER,
            GRAPHIC_POLYGON,
            GRAPHIC_GROUPED,
            GRAPHIC_SEGMENT,
            GRAPHIC_BEZIER,
            GRAPHIC_RECTANGLE,
            GRAPHIC_LOCKED,
            GRAPHIC_ROUNDED,
            GRAPHIC_CIRCLE,
            EDGE_CUTS,
        ]
    );
    // A limit of nine shows the seven texts and the text box, then one
    // graphic.
    let body = scene
        .query(json!({"region": board, "kinds": ["graphic", "text", "text_box"], "limit": 9}))
        .await;
    assert_eq!(uuids(&body, "texts"), TEXTS);
    assert_eq!(uuids(&body, "text_boxes"), [TEXT_BOX]);
    assert_eq!(uuids(&body, "graphics"), [GRAPHIC_ARC]);
    assert_eq!(
        (&body["total"], &body["truncated"]),
        (&json!(19), &json!(true))
    );
}

#[tokio::test]
async fn geometry_adds_each_text_and_graphic_shape() {
    let scene = Scene::new(Kicad::board()).await;
    let board = region([79.0, 79.0, 163.0, 143.0]);
    let compact = scene
        .query(json!({"region": board, "kinds": ["text", "text_box", "graphic"]}))
        .await;
    // A row names where an item lies; geometry adds its extent and strokes.
    assert!(compact["graphics"][0].get("start").is_some());
    for (key, field) in [
        ("texts", "box"),
        ("text_boxes", "box"),
        ("graphics", "box"),
        ("graphics", "width"),
        ("graphics", "filled"),
    ] {
        assert!(compact[key][0].get(field).is_none(), "{key} {field}");
    }
    let body = scene
        .query(json!({"region": board, "kinds": ["text", "text_box", "graphic"], "geometry": true}))
        .await;
    let text = &body["texts"][2];
    assert_eq!(text["uuid"], TEXT_LEFT_30);
    assert_eq!(
        text["box"],
        json!({"x_min": 86.575875, "y_min": 99.560394, "x_max": 93.841373, "y_max": 104.734606}),
    );
    assert_eq!(
        body["text_boxes"][0]["box"],
        json!({"x_min": 83.95, "y_min": 129.95, "x_max": 94.05, "y_max": 134.05})
    );
    let graphic = |id: &str| {
        body["graphics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["uuid"] == id)
            .unwrap()
    };
    let rectangle = graphic(GRAPHIC_RECTANGLE);
    assert_eq!(
        (&rectangle["top_left"], &rectangle["bottom_right"]),
        (
            &json!({"x": 152.0, "y": 89.0}),
            &json!({"x": 158.0, "y": 92.0})
        )
    );
    assert_eq!(
        (&rectangle["width"], &rectangle["filled"]),
        (&json!(0.15), &json!(false))
    );
    assert_eq!(graphic(GRAPHIC_ROUNDED)["corner_radius"], 0.8);
    assert_eq!(graphic(GRAPHIC_CIRCLE)["filled"], true);
    assert_eq!(
        graphic(GRAPHIC_BEZIER)["control1"],
        json!({"x": 153.0, "y": 114.0})
    );
    assert_eq!(graphic(GRAPHIC_ARC)["mid"], json!({"x": 154.0, "y": 100.0}));
    assert_eq!(
        graphic(GRAPHIC_CIRCLE)["radius_point"],
        json!({"x": 155.5, "y": 105.0})
    );
    // A polygon's compact row counts its nodes; geometry gives them.
    assert_eq!(graphic(GRAPHIC_POLYGON)["point_count"], 5);
    let polygon = &graphic(GRAPHIC_POLYGON)["polygons"];
    assert_eq!(polygon[0]["outline"].as_array().unwrap().len(), 5);
    assert_eq!(polygon[0]["holes"], json!([]));
    assert_eq!(
        graphic(GRAPHIC_COPPER)["box"],
        json!({"x_min": 151.85, "y_min": 121.85, "x_max": 157.15, "y_max": 123.15})
    );
    assert_eq!(graphic(GRAPHIC_COPPER)["width"], 0.3);
}

#[tokio::test]
async fn geometry_gives_a_polygon_graphics_arc_node_as_start_mid_and_end() {
    let scene = Scene::new(Kicad::query_board()).await;
    let body = scene
        .query(
            json!({"region": region([179.0, 94.0, 191.0, 106.0]), "kinds": ["graphic"],
            "geometry": true}),
        )
        .await;
    let outline = &body["graphics"][0]["polygons"][0]["outline"];
    assert_eq!(uuids(&body, "graphics"), [Q_ARC_POLYGON]);
    assert_eq!(
        outline,
        &json!([
            {"x": 180.0, "y": 95.0},
            {"type": "arc", "start": {"x": 185.0, "y": 95.0}, "mid": {"x": 190.0, "y": 100.0},
                "end": {"x": 185.0, "y": 105.0}},
            {"x": 180.0, "y": 105.0}
        ])
    );
    assert_eq!(body["graphics"][0]["point_count"], 3);
}

/// The graphic query of the whole board fails its read, and says why; the
/// failure is captured once, the one report KiCad's answer earns.
async fn graphic_read_fails(kicad: Kicad, says: &str) {
    let scene = Scene::new(kicad).await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
    let (error, body) = scene
        .call(json!({"region": region([79.0, 79.0, 163.0, 143.0]), "kinds": ["graphic"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], READ_FAILURE, "{body}");
    assert!(body["message"].as_str().unwrap().contains(says), "{body}");
    assert_eq!(reporter.captured().len(), 1, "{body}");
}

/// A board of KiCad 11's `gr_ellipse` or `gr_ellipse_arc` (#1901), with KiCad
/// 11.0.0-rc1's `GetItems` and `GetBoundingBox` answers for it and the table of
/// those boxes; see the README beside them.
struct EllipseBoard {
    text: &'static str,
    items: &'static [u8],
    boxes: &'static [u8],
    table: &'static str,
}

macro_rules! ellipse_board {
    ($name:literal) => {{
        macro_rules! file {
            ($suffix:literal) => {
                concat!(
                    "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/",
                    $name,
                    $suffix
                )
            };
        }
        EllipseBoard {
            text: include_str!(file!(".kicad_pcb")),
            items: include_bytes!(file!(".items.ipc.bin")),
            boxes: include_bytes!(file!(".boxes.ipc.bin")),
            table: include_str!(file!(".tsv")),
        }
    }};
}

const ELLIPSES: EllipseBoard = ellipse_board!("ellipse");
const ELLIPSE_ARCS: EllipseBoard = ellipse_board!("ellipse_arcs");
/// The cut-out of [`ELLIPSES`]: centre (110, 80), radii 4 and 2 mm, turned 100°.
const ELLIPSE_CUTOUT: &str = "7343a7d7-143f-5e57-b23e-7741918bd7d9";

impl EllipseBoard {
    fn kicad(&self) -> Kicad {
        Kicad {
            items: commands::GetItemsResponse::decode(self.items)
                .unwrap()
                .items,
            groups: Vec::new(),
            captured_boxes: self.boxes,
            texts: vec![self.text.to_string()],
            ..Kicad::board()
        }
    }

    /// The UUIDs of its ellipses and elliptical arcs, sorted.
    fn ellipses(&self) -> Vec<String> {
        ellipse_ids(self.text)
    }

    /// KiCad's box of each item, as `geometry` gives one.
    fn kicad_boxes(&self) -> BTreeMap<&str, Value> {
        let rows = self.table.lines().filter(|line| !line.starts_with('#'));
        rows.map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            let nm = |index: usize| columns[index].parse::<i64>().unwrap();
            let (x, y) = (nm(2), nm(3));
            let bounds = json!({"x_min": x as f64 / 1e6, "y_min": y as f64 / 1e6,
                "x_max": (x + nm(4)) as f64 / 1e6, "y_max": (y + nm(5)) as f64 / 1e6});
            (columns[1], bounds)
        })
        .collect()
    }
}

/// The UUIDs of the ellipses and elliptical arcs in a board's text, sorted.
fn ellipse_ids(text: &str) -> Vec<String> {
    let tree = copperpour_sexp::parse_sexp(text).unwrap();
    let mut ids: Vec<String> = ["gr_ellipse", "gr_ellipse_arc"]
        .iter()
        .flat_map(|head| tree.find_all(head))
        .map(|node| node.find_str("uuid").unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

/// A graphic whose geometry the vendored protocol lacks is listed by KiCad's
/// box of it, and the rest of the region with it (#1900).
#[tokio::test]
async fn kicad_11s_ellipses_are_listed_by_kicads_box_with_the_rest() {
    for board in [ELLIPSES, ELLIPSE_ARCS] {
        let scene = Scene::new(board.kicad()).await;
        let whole = region([50.0, 45.0, 150.0, 115.0]);
        let body = scene.query(json!({"region": whole})).await;
        let graphics = body["graphics"].as_array().unwrap();
        let unread: Vec<&str> = graphics
            .iter()
            .filter(|row| row["shape"].is_null())
            .map(|row| row["uuid"].as_str().unwrap())
            .collect();
        assert_eq!(unread, board.ellipses(), "{body}");
        let mut listed = listed(&body);
        listed.sort();
        let boxes = board.kicad_boxes();
        assert_eq!(listed, boxes.keys().copied().collect::<Vec<_>>(), "{body}");
        assert_eq!(body["complete"], true, "{body}");

        let body = scene
            .query(json!({"region": whole, "kinds": ["graphic"], "geometry": true}))
            .await;
        for row in body["graphics"].as_array().unwrap() {
            assert_eq!(row["box"], boxes[row["uuid"].as_str().unwrap()], "{row}");
        }
    }
}

#[tokio::test]
async fn an_ellipse_meets_a_region_by_kicads_box_of_it() {
    // KiCad's box of the cut-out: (107.886497, 76.020489) to (112.113503,
    // 83.979511) mm.
    let scene = Scene::new(ELLIPSES.kicad()).await;
    for (area, matching, listed, crossing) in [
        ([107.88, 76.02, 112.12, 83.98], "contained", true, 0),
        ([107.89, 76.02, 112.12, 83.98], "contained", false, 1),
        ([107.0, 75.0, 107.89, 77.0], "intersecting", true, 1),
        ([107.0, 75.0, 107.88, 77.0], "intersecting", false, 0),
    ] {
        let body = scene
            .query(
                json!({"region": region(area), "kinds": ["graphic"], "match": matching,
                "layers": ["Edge.Cuts"]}),
            )
            .await;
        // The outline around it all holds each region in its box.
        let of_outline = 1;
        assert_eq!(
            uuids(&body, "graphics").contains(&ELLIPSE_CUTOUT.to_string()),
            listed,
            "{area:?} {matching}: {body}"
        );
        assert_eq!(
            body["crossing_count"],
            crossing + of_outline,
            "{area:?} {matching}: {body}"
        );
    }
}

/// Run only on a disposable copy of `ellipse.kicad_pcb` or
/// `ellipse_arcs.kicad_pcb` open in KiCad 11, `kicad-cli api-server` included:
/// `query_pcb_items` lists every ellipse and `transform_pcb_items` refuses each
/// and leaves the board as it was. With `COPPERPOUR_CAPTURE_IPC_FIXTURE` set to
/// a directory, first writes the captures there.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_ELLIPSE_FIXTURE=... cargo test
/// -p copperpour-tools-pcb --locked live_kicad_11_ellipses -- --ignored
#[tokio::test]
#[ignore = "requires a disposable copy of an ellipse board open in KiCad 11 and its API socket"]
async fn live_kicad_11_ellipses_are_listed_and_not_moved() {
    let path = std::path::PathBuf::from(
        std::env::var("COPPERPOUR_LIVE_ELLIPSE_FIXTURE").expect("name the open copy"),
    );
    let address = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET");
    if let Ok(dir) = std::env::var("COPPERPOUR_CAPTURE_IPC_FIXTURE") {
        capture_ellipse_board(&address, &path, Path::new(&dir));
    }
    let ellipses = ellipse_ids(&std::fs::read_to_string(&path).unwrap());
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: address,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let call = |name: &str, mut args: Value| {
        args["board"] = json!(path);
        let message = json!({"jsonrpc": "2.0", "id": 1900, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let handler = &handler;
        async move {
            let response = handler.handle_message(message).await.unwrap();
            let result = response.result.unwrap();
            let text = result["content"][0]["text"].as_str().unwrap();
            let body: Value = serde_json::from_str(text).unwrap();
            (result["isError"] == true, body)
        }
    };
    let all = json!({"region": region([50.0, 45.0, 150.0, 115.0])});
    let (error, found) = call("query_pcb_items", all.clone()).await;
    assert!(!error, "{found}");
    let graphics = found["graphics"].as_array().unwrap();
    let unread = graphics.iter().filter(|row| row["shape"].is_null());
    let unread: Vec<&str> = unread.map(|row| row["uuid"].as_str().unwrap()).collect();
    assert_eq!(unread, ellipses);
    assert_eq!(uuids(&found, "vias").len(), 1);
    for id in &ellipses {
        let args = json!({"uuids": [id], "offset": {"x": 1, "y": 0}});
        let (error, refused) = call("transform_pcb_items", args).await;
        assert!(error, "{refused}");
        assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    }
    let (_, after) = call("query_pcb_items", all).await;
    assert_eq!(after["revision"], found["revision"]);
}

/// Write KiCad's items of the open board, and its boxes of them, as
/// `<board>.items.ipc.bin` and `<board>.boxes.ipc.bin`.
fn capture_ellipse_board(address: &str, board: &Path, dir: &Path) {
    let client = KiCadIpcClient::new(address);
    let document = client.get_open_documents().unwrap().remove(0);
    let classes = [Kot::KotPcbFootprint, Kot::KotPcbVia, Kot::KotPcbShape];
    let items = client
        .get_items_of_types_in(document.clone(), &classes)
        .unwrap();
    let id_of = |any: &prost_types::Any| {
        let bytes = any.value.as_slice();
        let id = match any_type_name(any) {
            FOOTPRINT => FootprintInstance::decode(bytes).unwrap().id,
            VIA => Via::decode(bytes).unwrap().id,
            _ => BoardGraphicShape::decode(bytes).unwrap().id,
        };
        id.unwrap().value
    };
    let ids: Vec<String> = items.iter().map(id_of).collect();
    let (ids, boxes): (Vec<_>, Vec<_>) = client
        .get_item_boxes_in(document, &ids)
        .unwrap()
        .into_iter()
        .map(|(value, bounds)| (Kiid { value }, bounds))
        .unzip();
    let stem = board.file_stem().unwrap().to_str().unwrap();
    let write = |what: &str, bytes: Vec<u8>| {
        std::fs::write(dir.join(format!("{stem}.{what}.ipc.bin")), bytes).unwrap();
    };
    let items = commands::GetItemsResponse {
        status: ItemRequestStatus::IrsOk as i32,
        items,
        ..Default::default()
    };
    write("items", items.encode_to_vec());
    let boxes = commands::GetBoundingBoxResponse { items: ids, boxes };
    write("boxes", boxes.encode_to_vec());
}

/// A graphic without its shape, built here: KiCad never sends one.
#[tokio::test]
async fn a_graphic_with_no_shape_fails_the_call_instead_of_vanishing() {
    let mut kicad = Kicad::board();
    change_graphic(&mut kicad, GRAPHIC_SEGMENT, |g| g.shape = None);
    graphic_read_fails(kicad, "no shape").await;
}

#[tokio::test]
async fn a_polygon_with_no_rings_fails_the_call_instead_of_vanishing() {
    // A polygon KiCad sends without a ring has nothing to hold or meet; no
    // tool can write one.
    let mut kicad = Kicad::board();
    change_graphic(&mut kicad, GRAPHIC_POLYGON, |g| {
        g.shape.as_mut().unwrap().geometry = Some(Geometry::Polygon(PolySet::default()));
    });
    graphic_read_fails(kicad, "no geometry").await;
}

/// A polygon outline with a node without geometry, or an arc node without its
/// mid point, is not a ring the query can read; KiCad never sends one, so it
/// is built here. The read fails through `ring_points` and names the graphic.
#[tokio::test]
async fn a_graphic_ring_that_cannot_be_read_fails_the_read() {
    use copperpour_ipc::proto::kiapi::common::types::{ArcStartMidEnd, PolyLine, PolyLineNode};
    let vertex = |x: f64, y: f64| PolyLineNode {
        geometry: Some(NodeGeometry::Point(copperpour_ipc::builders::vec2(x, y))),
    };
    let blank = PolyLineNode { geometry: None };
    let arc_without_mid = PolyLineNode {
        geometry: Some(NodeGeometry::Arc(ArcStartMidEnd {
            start: Some(copperpour_ipc::builders::vec2(143.0, 102.0)),
            mid: None,
            end: Some(copperpour_ipc::builders::vec2(145.0, 102.0)),
        })),
    };
    for (broken, says) in [
        (blank, "a node has no geometry"),
        (
            arc_without_mid,
            "an arc node lacks a start, mid or end point",
        ),
    ] {
        let mut kicad = Kicad::board();
        change_graphic(&mut kicad, GRAPHIC_POLYGON, |g| {
            g.shape.as_mut().unwrap().geometry = Some(Geometry::Polygon(PolySet {
                polygons: vec![PolygonWithHoles {
                    outline: Some(PolyLine {
                        nodes: vec![vertex(140.0, 100.0), broken, vertex(150.0, 110.0)],
                        closed: true,
                    }),
                    holes: Vec::new(),
                }],
            }));
        });
        let says = format!("graphic '{GRAPHIC_POLYGON}': {says}");
        graphic_read_fails(kicad, &says).await;
    }
}

/// Run only on a disposable copy of the fixture board open in pcbnew: it
/// moves the texts, text box and graphics this query lists on the left and
/// right of the board with `transform_pcb_items`, compares the moved items
/// with pcbnew's own move in `oracle.json`, checks KiCad's own box of
/// `text_left_30` against the box this query lists, takes the move back with
/// one KiCad undo, checks the board text is as found, and never saves.
/// KICAD_API_SOCKET=... COPPERPOUR_LIVE_TRANSFORM_FIXTURE=... cargo test -p copperpour-tools-pcb
/// --locked live_queried_texts_and_graphics_move_with_their_block -- --ignored --nocapture
#[tokio::test]
#[ignore = "requires a disposable copy of the kinds board open in pcbnew and its API socket"]
async fn live_queried_texts_and_graphics_move_with_their_block() {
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
    let nm = |mm: &Value| (mm.as_f64().unwrap() * 1e6).round() as i64;
    // Each listed item as pcbnew holds it, in nm, by UUID: a text's anchor
    // and angle, a text box's box, a graphic's defining points.
    let held = |body: &Value| -> BTreeMap<String, Vec<i64>> {
        let mut out = BTreeMap::new();
        for row in body["texts"].as_array().unwrap() {
            let angle = (row["rotation"].as_f64().unwrap() * 1e3).round() as i64;
            out.insert(
                row["uuid"].as_str().unwrap().into(),
                vec![nm(&row["x"]), nm(&row["y"]), angle],
            );
        }
        for row in body["text_boxes"].as_array().unwrap() {
            let b = &row["box"];
            let corners = ["x_min", "y_min", "x_max", "y_max"].map(|key| nm(&b[key]));
            out.insert(row["uuid"].as_str().unwrap().into(), corners.to_vec());
        }
        for row in body["graphics"].as_array().unwrap() {
            let points: Vec<&Value> = match row["polygons"].as_array() {
                Some(polygons) => polygons[0]["outline"].as_array().unwrap().iter().collect(),
                None => [
                    "start",
                    "control1",
                    "control2",
                    "mid",
                    "top_left",
                    "bottom_right",
                    "center",
                    "radius_point",
                    "end",
                ]
                .iter()
                .filter_map(|key| row.get(*key))
                .collect(),
            };
            let flat = points.iter().flat_map(|p| [nm(&p["x"]), nm(&p["y"])]);
            out.insert(row["uuid"].as_str().unwrap().into(), flat.collect());
        }
        out
    };
    let pcbnew = |case: &str, ids: &[String]| -> BTreeMap<String, Vec<i64>> {
        ids.iter()
            .map(|id| {
                let item = &oracle["cases"][case][id];
                let at = |p: &Value| [p[0].as_i64().unwrap(), p[1].as_i64().unwrap()];
                let points: Vec<[i64; 2]> = item["points"]
                    .as_array()
                    .map(|points| points.iter().map(at).collect())
                    .unwrap_or_default();
                let held = match item["kind"].as_str().unwrap() {
                    "text" => {
                        let angle = (item["angle"].as_f64().unwrap() * 1e3).round() as i64;
                        let [x, y] = at(&item["at"]);
                        vec![x, y, angle]
                    }
                    // KiCad's box of the text box reaches half its 0.1 mm
                    // border past its corners.
                    "text_box" => {
                        let xs = points.iter().map(|p| p[0]);
                        let ys = points.iter().map(|p| p[1]);
                        vec![
                            xs.clone().min().unwrap() - 50_000,
                            ys.clone().min().unwrap() - 50_000,
                            xs.max().unwrap() + 50_000,
                            ys.max().unwrap() + 50_000,
                        ]
                    }
                    _ => points.iter().flatten().copied().collect(),
                };
                (id.clone(), held)
            })
            .collect()
    };
    // Five texts and seven graphics on the left and right of the board, and
    // the text box below them; the locked and grouped ones and the Edge.Cuts
    // outline lie outside.
    let (x0, y0, x1, y1) = (83.0, 83.0, 159.0, 120.5);
    let query = json!({"region": region([x0, y0, x1, y1]), "kinds": ["text", "graphic"],
        "geometry": true});
    let (error, found) = call("query_pcb_items", query.clone()).await;
    assert!(!error, "{found}");
    let (error, boxed) = call(
        "query_pcb_items",
        json!({"region": region([83.0, 129.0, 95.0, 135.0]), "kinds": ["text_box"],
            "geometry": true}),
    )
    .await;
    assert!(!error, "{boxed}");
    assert_eq!(uuids(&found, "texts").len(), 5, "{found}");
    assert_eq!(uuids(&found, "graphics").len(), 7, "{found}");
    assert_eq!(uuids(&boxed, "text_boxes"), [TEXT_BOX]);
    let mut all = found.clone();
    all["text_boxes"] = boxed["text_boxes"].clone();
    let ids: Vec<String> = held(&all).into_keys().collect();
    assert_eq!(held(&all), pcbnew("held", &ids));
    // KiCad's own box of the turned text is the box the query lists.
    let live_box = &found["texts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["uuid"] == TEXT_LEFT_30)
        .unwrap()["box"];
    assert_eq!(
        live_box,
        &json!({"x_min": 86.575875, "y_min": 99.560394, "x_max": 93.841373, "y_max": 104.734606})
    );
    let (dx, dy) = (
        nm_to_mm(oracle["offset_nm"][0].as_i64().unwrap()),
        nm_to_mm(oracle["offset_nm"][1].as_i64().unwrap()),
    );
    let args = json!({"uuids": ids, "offset": {"x": dx, "y": dy}});
    let (error, plan) = call("transform_pcb_items", args.clone()).await;
    assert!(!error, "{plan}");
    let mut apply = args;
    apply["dry_run"] = json!(false);
    apply["expected_plan_revision"] = plan["plan_revision"].clone();
    let (error, applied) = call("transform_pcb_items", apply).await;
    assert!(!error, "{applied}");
    let again = |query: &Value, dx: f64, dy: f64| {
        let mut moved = query.clone();
        for (key, shift) in [("x_min", dx), ("x_max", dx), ("y_min", dy), ("y_max", dy)] {
            moved["region"][key] = json!(moved["region"][key].as_f64().unwrap() + shift);
        }
        moved
    };
    let (_, moved) = call("query_pcb_items", again(&query, dx, dy)).await;
    let box_query = json!({"region": region([83.0, 129.0, 95.0, 135.0]), "kinds": ["text_box"],
        "geometry": true});
    let (_, moved_box) = call("query_pcb_items", again(&box_query, dx, dy)).await;
    KiCadIpcClient::new(address)
        .run_action("common.Interactive.undo")
        .unwrap();
    let (error, undone) = call("query_pcb_items", query).await;
    assert!(!error, "{undone}");
    let mut moved = moved;
    moved["text_boxes"] = moved_box["text_boxes"].clone();
    assert_eq!(held(&moved), pcbnew("offset", &ids));
    assert_eq!(undone["revision"], found["revision"]);
}

#[test]
fn the_query_boards_capture_holds_each_item_its_readme_names() {
    // KiCad's box of every item and group of the board, by KIID.
    let boxes = commands::GetBoundingBoxResponse::decode(QUERY_BOXES).unwrap();
    let mut held: Vec<_> = boxes.items.iter().map(|id| id.value.as_str()).collect();
    held.sort_unstable();
    let mut named = [
        Q_TRIANGLE,
        Q_CIRCLE,
        Q_PENTAGON,
        Q_ROUNDED,
        Q_HATCHED,
        Q_ARC_POLYGON,
        Q_COPPER_SEGMENT,
        Q_DIMENSION,
        Q_POINT_GROUPED,
        Q_POINT_ALONE,
        Q_TRACK,
        Q_GROUP,
    ];
    named.sort_unstable();
    assert_eq!(held, named);
}

/// A filled polygon graphic of two outlines is the area of either: a region
/// wholly inside the second, far from the first, meets it. An API client's
/// create is the only source of one, since KiCad's editor splits outlines into
/// a shape each (`pcbnew/tools/item_modification_routine.cpp:522-534`).
#[tokio::test]
async fn a_filled_polygon_of_two_outlines_meets_the_region_by_either() {
    let mut kicad = Kicad::board();
    let square = |x0: f64, y0: f64, x1: f64, y1: f64| PolygonWithHoles {
        outline: Some(PolyLine {
            nodes: [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .into_iter()
                .map(|(x, y)| PolyLineNode {
                    geometry: Some(NodeGeometry::Point(copperpour_ipc::builders::vec2(x, y))),
                })
                .collect(),
            closed: true,
        }),
        holes: Vec::new(),
    };
    change_graphic(&mut kicad, GRAPHIC_POLYGON, |graphic| {
        graphic.shape.as_mut().unwrap().geometry = Some(Geometry::Polygon(PolySet {
            polygons: vec![
                square(140.0, 100.0, 144.0, 104.0),
                square(130.0, 100.0, 134.0, 104.0),
            ],
        }));
    });
    let scene = Scene::new(kicad).await;
    for inside in [[141.0, 101.0, 143.0, 103.0], [131.0, 101.0, 133.0, 103.0]] {
        let body = scene.query(crossing(inside)).await;
        assert_eq!(uuids(&body, "graphics"), [GRAPHIC_POLYGON], "{inside:?}");
    }
    let body = scene.query(crossing([136.0, 101.0, 138.0, 103.0])).await;
    assert_eq!(uuids(&body, "graphics"), Vec::<String>::new(), "{body}");
}

#[test]
fn a_corner_radius_is_held_to_half_the_shorter_side() {
    // KiCad holds a rounded rectangle's radius so its corners never overlap.
    assert_eq!(held_corner_radius(0.8, 6.0, 4.0), 0.8);
    assert_eq!(held_corner_radius(8.0, 10.0, 10.0), 5.0);
    assert_eq!(held_corner_radius(8.0, 10.0, 4.0), 2.0);
    assert_eq!(held_corner_radius(8.0, 4.0, 10.0), 2.0);
    assert_eq!(held_corner_radius(0.0, 10.0, 4.0), 0.0);
}

/// The enabled layers the query board's capture serves are the layers
/// `layers` takes.
#[tokio::test]
async fn layers_are_taken_from_the_enabled_layers_kicad_gave_for_the_query_board() {
    let scene = Scene::new(Kicad::query_board()).await;
    let board = region([90.0, 80.0, 200.0, 150.0]);
    let body = scene
        .query(json!({"region": board, "layers": ["User.2"]}))
        .await;
    assert_eq!(listed(&body), [Q_HATCHED]);
    let body = scene
        .query(json!({"region": board, "layers": ["F.Cu"]}))
        .await;
    assert_eq!(listed(&body), [Q_TRACK, Q_COPPER_SEGMENT]);
    let (error, body) = scene
        .call(json!({"region": board, "layers": ["User.2", "User.5"]}))
        .await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["field"], "layers[1]", "{body}");
    assert!(
        body["message"].as_str().unwrap().contains(&format!(
            "the board has no layer User.5: its layers are {BOARD_LAYERS}"
        )),
        "{body}"
    );
}

/// The curve of the board's graphic_bezier, flattened for the query, lies
/// within the chord error of its chords everywhere: a curve sampled densely
/// has no sample further than [`ARC_CHORD_ERROR_NM`] from the nearest chord.
#[test]
fn a_flattened_bezier_curve_lies_within_the_chord_error_of_its_chords() {
    let items = commands::GetItemsResponse::decode(ITEMS[6]).unwrap().items;
    let curve = items
        .iter()
        .map(|any| BoardGraphicShape::decode(any.value.as_slice()).unwrap())
        .find(|graphic| {
            graphic
                .id
                .as_ref()
                .is_some_and(|id| id.value == GRAPHIC_BEZIER)
        })
        .and_then(|graphic| graphic.shape)
        .and_then(|shape| match shape.geometry {
            Some(Geometry::Bezier(bezier)) => Some(bezier),
            _ => None,
        })
        .unwrap();
    let p = [curve.start, curve.control1, curve.control2, curve.end].map(xy);
    let chords = flatten_bezier(p);
    assert!(chords.len() > 2, "the board's curve is more than one chord");
    let to_segment = |(x, y): Point, a: Point, b: Point| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - (a.0 + t * dx)).hypot(y - (a.1 + t * dy))
    };
    let mut worst = 0.0_f64;
    for step in 0..=20_000 {
        let (t, u) = (f64::from(step) / 20_000.0, 1.0 - f64::from(step) / 20_000.0);
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let at = (
            p.iter().zip(w).map(|(p, w)| p.0 * w).sum::<f64>(),
            p.iter().zip(w).map(|(p, w)| p.1 * w).sum::<f64>(),
        );
        let nearest = chords
            .windows(2)
            .map(|pair| to_segment(at, pair[0], pair[1]))
            .fold(f64::INFINITY, f64::min);
        worst = worst.max(nearest);
    }
    assert!(worst <= ARC_CHORD_ERROR_NM, "{worst} nm off its chords");
}
