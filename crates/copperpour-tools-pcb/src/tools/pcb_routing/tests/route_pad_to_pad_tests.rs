//! `route_pad_to_pad` writes to the live board, so its pad positions must come
//! from there too (#700). The saved board is KiCad's own two-resistor fixture;
//! the mock KiCad holds the same board with R1 moved 10 mm and not saved.
use super::*;
use crate::tools::pcb_board::board_mock::{
    board_document, ctx_talking_to, spawn_kicad_holding_board,
};
use copperpour_ipc::proto::kiapi;
use kiapi::common::types::DocumentSpecifier;
use prost::Message;
use std::path::Path;
use std::sync::{Arc, Mutex};

const SAVED: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");

/// Each board command the mock served, with the document it named.
type Named = Arc<Mutex<Vec<(&'static str, Option<DocumentSpecifier>)>>>;
/// The (start, end) of every track KiCad was asked to create.
type Tracks = Arc<Mutex<Vec<((f64, f64), (f64, f64))>>>;

pub(in crate::tools::pcb_routing) fn footprint(
    reference: &str,
    at: (f64, f64),
    pads: &[(&str, f64, f64)],
) -> prost_types::Any {
    let items = pads
        .iter()
        .map(|(number, x, y)| {
            copperpour_ipc::builders::pack_any(
                &kiapi::board::types::Pad {
                    number: number.to_string(),
                    position: Some(copperpour_ipc::builders::vec2(*x, *y)),
                    ..Default::default()
                },
                "kiapi.board.types.Pad",
            )
        })
        .collect();
    copperpour_ipc::builders::pack_any(
        &kiapi::board::types::FootprintInstance {
            position: Some(copperpour_ipc::builders::vec2(at.0, at.1)),
            reference_field: Some(kiapi::board::types::Field {
                name: "Reference".to_string(),
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: reference.to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.FootprintInstance",
    )
}

fn result_text(result: &CallToolResult) -> &str {
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text");
    };
    text
}

fn point_mm(v: &kiapi::common::types::Vector2) -> (f64, f64) {
    use copperpour_ipc::builders::nm_to_mm;
    (nm_to_mm(v.x_nm), nm_to_mm(v.y_nm))
}

/// A KiCad holding the board at `board_path` with `footprints` on it, recording the
/// document each board command names and every track it creates.
fn spawn_live_board(
    board_path: &Path,
    footprints: Vec<prost_types::Any>,
    named: Named,
    tracks: Tracks,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board_path, move |command| {
        let bytes = command.value.as_slice();
        if command.type_url.ends_with("GetItems") {
            let request = kiapi::common::commands::GetItems::decode(bytes).unwrap();
            named
                .lock()
                .unwrap()
                .push(("GetItems", request.header.and_then(|h| h.document)));
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: footprints.clone(),
                },
                "kiapi.common.commands.GetItemsResponse",
            ));
        }
        if command.type_url.ends_with("GetBoardEnabledLayers") {
            let request = kiapi::board::commands::GetBoardEnabledLayers::decode(bytes).unwrap();
            named
                .lock()
                .unwrap()
                .push(("GetBoardEnabledLayers", request.board));
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: 2,
                    layers: vec![
                        kiapi::board::types::BoardLayer::BlFCu as i32,
                        kiapi::board::types::BoardLayer::BlBCu as i32,
                    ],
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            ));
        }
        if command.type_url.ends_with("GetNets") {
            let request = kiapi::board::commands::GetNets::decode(bytes).unwrap();
            named.lock().unwrap().push(("GetNets", request.board));
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: vec![copperpour_ipc::builders::net("VCC", 1)],
                },
                "kiapi.board.commands.NetsResponse",
            ));
        }
        if command.type_url.ends_with("CreateItems") {
            let request = kiapi::common::commands::CreateItems::decode(bytes).unwrap();
            named
                .lock()
                .unwrap()
                .push(("CreateItems", request.header.and_then(|h| h.document)));
            for item in &request.items {
                let track = kiapi::board::types::Track::decode(item.value.as_slice()).unwrap();
                tracks.lock().unwrap().push((
                    point_mm(track.start.as_ref().unwrap()),
                    point_mm(track.end.as_ref().unwrap()),
                ));
            }
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::CreateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items: request
                        .items
                        .into_iter()
                        .map(|item| kiapi::common::commands::ItemCreationResult {
                            status: Some(kiapi::common::commands::ItemStatus {
                                code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                error_message: String::new(),
                            }),
                            item: Some(item),
                        })
                        .collect(),
                },
                "kiapi.common.commands.CreateItemsResponse",
            ));
        }
        None
    })
}

/// R1 at (100, 60) live, R2 where the file has it. Pad positions are the
/// file's local offsets (-0.5 / +0.5) added to each live anchor.
pub(in crate::tools::pcb_routing) fn moved_r1() -> Vec<prost_types::Any> {
    vec![
        footprint(
            "R1",
            (100.0, 60.0),
            &[("1", 99.5, 60.0), ("2", 100.5, 60.0)],
        ),
        footprint(
            "R2",
            (110.0, 50.0),
            &[("1", 109.5, 50.0), ("2", 110.5, 50.0)],
        ),
    ]
}

fn route_args(board_path: &Path, pad1: &str) -> serde_json::Value {
    json!({
        "board": board_path, "net_name": "VCC",
        "ref1": "R1", "pad1": pad1, "ref2": "R2", "pad2": "2"
    })
}

fn saved_board() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let board_path = dir.path().join("specctra_two_resistors.kicad_pcb");
    std::fs::write(&board_path, SAVED).unwrap();
    (dir, board_path)
}

#[tokio::test]
async fn routes_between_the_live_pads_not_the_saved_ones() {
    let (_dir, board_path) = saved_board();
    let (named, tracks) = (Named::default(), Tracks::default());
    let server = spawn_live_board(&board_path, moved_r1(), named.clone(), tracks.clone());
    let ctx = ctx_talking_to(server.address().to_string());

    let result = handle_route_pad_to_pad(&route_args(&board_path, "1"), &ctx)
        .await
        .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    // The L-bend the issue's save-then-route control produced on KiCad
    // 10.0.6: (99.5, 60) → (110.5, 60) → (110.5, 50). Without the save,
    // the start was the saved (99.5, 50), 10 mm from the live pad.
    assert_eq!(
        *tracks.lock().unwrap(),
        [
            ((99.5, 60.0), (110.5, 60.0)),
            ((110.5, 60.0), (110.5, 50.0))
        ]
    );
    let body: serde_json::Value = serde_json::from_str(result_text(&result)).unwrap();
    assert_eq!(body["source"], "ipc");
    assert_eq!(body["from"]["x"], 99.5);
    assert_eq!(body["from"]["y"], 60.0);
    assert_eq!(body["to"]["x"], 110.5);
    assert_eq!(body["to"]["y"], 50.0);

    // Both pads are read from, and both tracks written to, the document
    // KiCad resolved for this board, not a blank or re-selected one.
    let resolved = Some(board_document(&board_path.to_string_lossy()));
    assert_eq!(
        *named.lock().unwrap(),
        [
            ("GetBoardEnabledLayers", resolved.clone()),
            ("GetNets", resolved.clone()),
            ("GetItems", resolved.clone()),
            ("GetItems", resolved.clone()),
            ("GetNets", resolved.clone()),
            ("CreateItems", resolved),
        ]
    );
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), SAVED);
}

#[tokio::test]
async fn a_footprint_only_in_the_saved_file_is_refused_without_copper() {
    let (_dir, board_path) = saved_board();
    let tracks = Tracks::default();
    let live = vec![footprint("R2", (110.0, 50.0), &[("2", 110.5, 50.0)])];
    let server = spawn_live_board(&board_path, live, Named::default(), tracks.clone());
    let ctx = ctx_talking_to(server.address().to_string());

    let result = handle_route_pad_to_pad(&route_args(&board_path, "1"), &ctx)
        .await
        .unwrap();

    assert!(result.is_error);
    assert!(
        result_text(&result).contains("Footprint 'R1' not found on the board open in KiCad"),
        "{:?}",
        result.content
    );
    assert!(tracks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_missing_live_pad_is_refused_without_copper() {
    let (_dir, board_path) = saved_board();
    let tracks = Tracks::default();
    let server = spawn_live_board(&board_path, moved_r1(), Named::default(), tracks.clone());
    let ctx = ctx_talking_to(server.address().to_string());

    let result = handle_route_pad_to_pad(&route_args(&board_path, "9"), &ctx)
        .await
        .unwrap();

    assert!(result.is_error);
    assert!(
        result_text(&result).contains("Pad '9' not found on 'R1'"),
        "{:?}",
        result.content
    );
    assert!(tracks.lock().unwrap().is_empty());
}
