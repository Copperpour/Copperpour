use super::fallback::spawn_rejecting_kicad;
use super::*;

// ─── Reading pads: live board first, file second ──────────────────────────

/// A board file whose R1 is stale — the state of the last save.
const SAVED_BOARD_WITH_R1: &str = "(kicad_pcb\n\
    \t(version 20260206)\n\
    \t(footprint \"R_0805\"\n\
    \t\t(at 5 5 90)\n\
    \t\t(property \"Reference\" \"R1\" (at 0 -1 0) (layer \"F.SilkS\"))\n\
    \t\t(pad \"1\" smd roundrect (at -0.9 0 105) (size 2.432 1.524)\n\
    \t\t\t(roundrect_rratio 0.25) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\")\n\
    \t\t\t(net \"SAVED\") (uuid \"11111111-1111-1111-1111-111111111111\"))\n\
    \t)\n\
    )\n";

fn live_pad(number: &str, x: f64, y: f64, net: &str) -> prost_types::Any {
    copperpour_ipc::builders::pack_any(
        &copperpour_ipc::gen::kiapi::board::types::Pad {
            id: Some(copperpour_ipc::gen::kiapi::common::types::Kiid {
                value: "22222222-2222-2222-2222-222222222222".to_string(),
            }),
            number: number.to_string(),
            r#type: copperpour_ipc::gen::kiapi::board::types::PadType::PtSmd as i32,
            position: Some(copperpour_ipc::builders::vec2(x, y)),
            net: Some(copperpour_ipc::gen::kiapi::board::types::Net {
                code: None,
                name: net.to_string(),
            }),
            pad_stack: Some(copperpour_ipc::gen::kiapi::board::types::PadStack {
                layers: vec![
                    copperpour_ipc::gen::kiapi::board::types::BoardLayer::BlFCu as i32,
                    copperpour_ipc::gen::kiapi::board::types::BoardLayer::BlFPaste as i32,
                    copperpour_ipc::gen::kiapi::board::types::BoardLayer::BlFMask as i32,
                ],
                copper_layers: vec![copperpour_ipc::gen::kiapi::board::types::PadStackLayer {
                    layer: copperpour_ipc::gen::kiapi::board::types::BoardLayer::BlFCu as i32,
                    shape: copperpour_ipc::gen::kiapi::board::types::PadStackShape::PssRoundrect
                        as i32,
                    size: Some(copperpour_ipc::builders::vec2(2.432, 1.524)),
                    corner_rounding_ratio: 0.25,
                    ..Default::default()
                }],
                angle: Some(copperpour_ipc::gen::kiapi::common::types::Angle {
                    value_degrees: 105.0,
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    )
}

fn live_custom_stack_pad(number: &str, x: f64, y: f64) -> prost_types::Any {
    use copperpour_ipc::gen::kiapi::board::types::{
        BoardLayer, DrillProperties, DrillShape, Pad, PadStack, PadStackLayer, PadStackShape,
        PadType,
    };

    let layer = |layer, shape, width, height| PadStackLayer {
        layer,
        shape,
        size: Some(copperpour_ipc::builders::vec2(width, height)),
        ..Default::default()
    };
    copperpour_ipc::builders::pack_any(
        &Pad {
            number: number.to_string(),
            r#type: PadType::PtPth as i32,
            position: Some(copperpour_ipc::builders::vec2(x, y)),
            pad_stack: Some(PadStack {
                layers: vec![
                    BoardLayer::BlFCu as i32,
                    BoardLayer::BlIn1Cu as i32,
                    BoardLayer::BlBCu as i32,
                ],
                copper_layers: vec![
                    layer(
                        BoardLayer::BlFCu as i32,
                        PadStackShape::PssCustom as i32,
                        3.0,
                        2.0,
                    ),
                    layer(
                        BoardLayer::BlIn1Cu as i32,
                        PadStackShape::PssCircle as i32,
                        1.5,
                        1.5,
                    ),
                    layer(
                        BoardLayer::BlBCu as i32,
                        PadStackShape::PssRectangle as i32,
                        2.0,
                        1.0,
                    ),
                ],
                drill: Some(DrillProperties {
                    start_layer: BoardLayer::BlFCu as i32,
                    end_layer: BoardLayer::BlBCu as i32,
                    diameter: Some(copperpour_ipc::builders::vec2(0.8, 1.2)),
                    shape: DrillShape::DsOblong as i32,
                    ..Default::default()
                }),
                angle: Some(copperpour_ipc::gen::kiapi::common::types::Angle {
                    value_degrees: 37.0,
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.Pad",
    )
}

fn live_footprint(reference: &str, pads: Vec<prost_types::Any>) -> prost_types::Any {
    use copperpour_ipc::gen::kiapi;
    copperpour_ipc::builders::pack_any(
        &kiapi::board::types::FootprintInstance {
            position: Some(copperpour_ipc::builders::vec2(100.0, 100.0)),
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
                items: pads,
                ..Default::default()
            }),
            ..Default::default()
        },
        "kiapi.board.types.FootprintInstance",
    )
}

/// A rep0 endpoint playing a KiCad that holds `board` open with `items` on
/// it — a live board carrying edits the file on disk has never seen.
fn spawn_kicad_holding(
    board: &Path,
    items: Vec<prost_types::Any>,
) -> crate::test_support::MockIpcServer {
    use copperpour_ipc::gen::kiapi;

    let board = board.to_string_lossy().to_string();
    crate::test_support::MockIpcServer::spawn("component-items", move |request| {
        let command = request.message.expect("a command");
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                        project: None,
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                board.clone(),
                            ),
                        ),
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if command.type_url.ends_with("GetItems") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: items.clone(),
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else {
            None
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    })
}

fn ctx_talking_to(address: String) -> ToolContext {
    ToolContext::new(
        crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: address,
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        std::sync::Arc::new(crate::router::ToolRouter::new()),
    )
}

fn parsed(res: &CallToolResult) -> serde_json::Value {
    serde_json::from_str(&result_text(res)).expect("json result")
}

#[tokio::test]
async fn pads_come_from_the_board_kicad_holds_not_the_last_save() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    let server = spawn_kicad_holding(
        &board,
        vec![live_footprint(
            "R1",
            vec![live_pad("1", 101.155, 66.11, "/VBUS")],
        )],
    );

    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!res.is_error, "{:?}", res.content);
    let body = parsed(&res);
    assert_eq!(body["source"], json!("ipc"));
    assert_eq!(body["pads"][0]["net"], json!("/VBUS"));
    assert_eq!(body["pads"][0]["x"], json!(101.155));
    assert_eq!(
        body["pads"][0]["uuid"],
        "22222222-2222-2222-2222-222222222222"
    );
    assert_eq!(body["pads"][0]["pad_type"], "smd");
    assert_eq!(body["pads"][0]["shape"], "roundrect");
    assert_eq!(body["pads"][0]["size"], json!({"x": 2.432, "y": 1.524}));
    assert_eq!(body["pads"][0]["rotation_deg"], 105.0);
    assert_eq!(body["pads"][0]["copper_layers"][0]["layer"], "F.Cu");
    assert_eq!(
        body["pads"][0]["layers"],
        json!(["F.Cu", "F.Paste", "F.Mask"])
    );
}

#[tokio::test]
async fn a_part_deleted_in_kicad_is_not_answered_from_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    let server = spawn_kicad_holding(&board, vec![]);

    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(res.is_error, "the live board no longer has R1");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&res).as_deref(),
        Some("invalid_argument")
    );
    assert!(result_text(&res).contains("open in KiCad"));
}

#[tokio::test]
async fn no_pads_from_kicad_is_refused_when_the_file_has_some() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    // The part is there, its pads are not — the shape a response we
    // failed to read would also take.
    let server = spawn_kicad_holding(&board, vec![live_footprint("R1", vec![])]);

    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(res.is_error, "'no pads' must not pass as an answer here");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&res).as_deref(),
        Some("conflict")
    );
    assert!(result_text(&res).contains("no pads"));
}

#[tokio::test]
async fn a_genuinely_pad_less_footprint_reads_as_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    // The saved file has no LOGO1 to disagree, so KiCad's answer stands.
    let server = spawn_kicad_holding(&board, vec![live_footprint("LOGO1", vec![])]);

    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "LOGO1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!res.is_error, "{:?}", res.content);
    let body = parsed(&res);
    assert_eq!(body["source"], json!("ipc"));
    assert_eq!(body["pad_count"], json!(0));
}

#[tokio::test]
async fn pads_fall_back_to_the_file_when_kicad_is_unreachable() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();

    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!res.is_error, "{:?}", res.content);
    let body = parsed(&res);
    assert_eq!(body["source"], json!("file"));
    assert_eq!(body["pads"][0]["net"], json!("SAVED"));
    assert_eq!(
        body["pads"][0]["uuid"],
        "11111111-1111-1111-1111-111111111111"
    );
    assert_eq!(body["pads"][0]["pad_type"], "smd");
    assert_eq!(body["pads"][0]["shape"], "roundrect");
    assert_eq!(body["pads"][0]["size"], json!({"x": 2.432, "y": 1.524}));
    assert_eq!(body["pads"][0]["rotation_deg"], 105.0);
    assert_eq!(body["pads"][0]["copper_layers"][0]["layer"], "F.Cu");
    assert_eq!(
        body["pads"][0]["layers"],
        json!(["F.Cu", "F.Paste", "F.Mask"])
    );
}

#[tokio::test]
async fn live_and_file_pad_geometry_use_the_same_response_shape() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    let server = spawn_kicad_holding(
        &board,
        vec![live_footprint("R1", vec![live_pad("1", 5.0, 5.9, "SAVED")])],
    );
    let args = json!({ "board": board.to_string_lossy(), "reference": "R1" });

    let live = handle_get_component_pads(&args, &ctx_talking_to(server.address().to_string()))
        .await
        .unwrap();
    let file = handle_get_component_pads(&args, &test_ctx()).await.unwrap();
    let live = parsed(&live);
    let file = parsed(&file);
    let live_keys: std::collections::BTreeSet<_> = live["pads"][0]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let file_keys: std::collections::BTreeSet<_> = file["pads"][0]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();

    assert_eq!(live_keys, file_keys);
}

#[tokio::test]
async fn live_custom_front_inner_back_stack_keeps_each_copper_geometry() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    let server = spawn_kicad_holding(
        &board,
        vec![live_footprint(
            "R1",
            vec![live_custom_stack_pad("1", 12.0, 34.0)],
        )],
    );

    let result = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = parsed(&result);
    assert_eq!(body["pads"][0]["shape"], "custom");
    assert_eq!(body["pads"][0]["rotation_deg"], 37.0);
    assert_eq!(body["pads"][0]["drill"]["shape"], "oval");
    assert_eq!(
        body["pads"][0]["copper_layers"].as_array().unwrap().len(),
        3
    );
    assert_eq!(body["pads"][0]["copper_layers"][0]["layer"], "F.Cu");
    assert_eq!(body["pads"][0]["copper_layers"][0]["shape"], "custom");
    assert_eq!(body["pads"][0]["copper_layers"][1]["layer"], "In1.Cu");
    assert_eq!(body["pads"][0]["copper_layers"][1]["shape"], "circle");
    assert_eq!(body["pads"][0]["copper_layers"][2]["layer"], "B.Cu");
    assert_eq!(body["pads"][0]["copper_layers"][2]["shape"], "rect");
}

#[tokio::test]
async fn saved_back_side_footprint_keeps_board_space_rotation_and_back_layers() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("back.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n\
         \t(footprint \"BackSide\"\n\
         \t\t(layer \"B.Cu\")\n\
         \t\t(at 20 30 45)\n\
         \t\t(property \"Reference\" \"U1\")\n\
         \t\t(pad \"1\" smd oval (at 2 -1 225) (size 2 1)\n\
         \t\t\t(layers \"B.Cu\" \"B.Paste\" \"B.Mask\"))\n\
         \t)\n\
         )\n",
    )
    .unwrap();

    let result = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "U1" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = parsed(&result);
    assert_eq!(body["pads"][0]["rotation_deg"], 225.0);
    assert_eq!(body["pads"][0]["shape"], "oval");
    assert_eq!(
        body["pads"][0]["layers"],
        json!(["B.Cu", "B.Paste", "B.Mask"])
    );
    assert_eq!(body["pads"][0]["copper_layers"][0]["layer"], "B.Cu");
}

#[tokio::test]
async fn kicad_authored_board_reports_the_saved_effective_pad_rotation() {
    let board =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/drc_ownership_j1.kicad_pcb");

    let result = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "J1" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = parsed(&result);
    assert_eq!(body["source"], "file");
    assert_eq!(body["pad_count"], 4);
    assert_eq!(body["pads"][0]["shape"], "rect");
    assert_eq!(body["pads"][0]["size"], json!({"x": 1.78, "y": 1.02}));
    assert_eq!(body["pads"][0]["rotation_deg"], 90.0);
    assert_eq!(body["pads"][0]["net"], "GND");
}

#[tokio::test]
async fn file_pad_reads_refuse_to_silently_drop_an_unreadable_pad() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n\
         \t(footprint \"Malformed\"\n\
         \t\t(at 5 5 0)\n\
         \t\t(property \"Reference\" \"R1\")\n\
         \t\t(pad \"1\" smd rect (size 1 1) (layers \"F.Cu\"))\n\
         \t)\n\
         )\n",
    )
    .unwrap();

    let result = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert!(result_text(&result).contains("Pad '1' on footprint 'R1' has no readable position"));
}

/// A mirroring `(transform ...)` root is refused as `malformed_file`, like an unreadable pad (#74).
#[tokio::test]
async fn file_pad_reads_refuse_a_non_rigid_transform_as_malformed_file() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n\
         \t(footprint \"Mirrored\"\n\
         \t\t(layer \"F.Cu\")\n\
         \t\t(transform (translate 5 5) (rotate 0) (scale -1 1))\n\
         \t\t(property \"Reference\" \"R1\")\n\
         \t\t(pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n\
         \t)\n\
         )\n",
    )
    .unwrap();

    let result = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("malformed_file"),
        "{}",
        result_text(&result)
    );
    assert!(result_text(&result).contains("Footprint 'R1' placement cannot be read"));
}

#[tokio::test]
async fn pad_reads_do_not_fall_back_when_reachable_kicad_rejects() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();

    let server = spawn_rejecting_kicad();
    let res = handle_get_component_pads(
        &json!({ "board": board.to_string_lossy(), "reference": "R1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(
        res.is_error,
        "a live rejection must not return stale file pads"
    );
    assert!(result_text(&res).contains("mock rejects everything"));
}

#[tokio::test]
async fn a_pad_position_carries_the_source_of_the_reading() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("b.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD_WITH_R1).unwrap();
    let server = spawn_kicad_holding(
        &board,
        vec![live_footprint(
            "R1",
            vec![live_pad("1", 101.155, 66.11, "/VBUS")],
        )],
    );

    let res = handle_get_pad_position(
        &json!({ "board": board.to_string_lossy(), "reference": "R1", "pad_number": "1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    let body = parsed(&res);
    assert_eq!(body["source"], json!("ipc"));
    assert_eq!(body["x"], json!(101.155));
}

#[derive(Clone, Copy)]
enum FootprintInventoryReply {
    MissingBody,
    UnexpectedItemType,
    DocumentNotFound,
    ValidEmpty,
}

fn spawn_kicad_with_inventory_reply(
    board: &std::path::Path,
    reply: FootprintInventoryReply,
) -> crate::test_support::MockIpcServer {
    use copperpour_ipc::gen::kiapi;

    let board = board.to_string_lossy().to_string();
    crate::test_support::MockIpcServer::spawn("pad-inventory-evidence", move |request| {
        let command = request.message.expect("a command");
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![kiapi::common::types::DocumentSpecifier {
                        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                        project: None,
                        identifier: Some(
                            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                board.clone(),
                            ),
                        ),
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if command.type_url.ends_with("GetItems") {
            match reply {
                FootprintInventoryReply::MissingBody => None,
                FootprintInventoryReply::UnexpectedItemType => {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            items: vec![copperpour_ipc::builders::pack_any(
                                &kiapi::board::types::Track::default(),
                                "kiapi.board.types.Track",
                            )],
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ))
                }
                FootprintInventoryReply::DocumentNotFound => {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound
                                as i32,
                            items: vec![],
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ))
                }
                FootprintInventoryReply::ValidEmpty => Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: vec![],
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )),
            }
        } else {
            None
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    })
}

async fn served_pad_call(
    ipc_address: String,
    tool: &str,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        ipc_address,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1020,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": arguments
            }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let body = serde_json::from_str::<serde_json::Value>(text)
        .unwrap_or_else(|_| panic!("{tool} returned non-JSON body: {text}"));
    (is_error, body)
}

#[tokio::test]
async fn live_pad_readers_skip_footprints_with_empty_references() {
    let board = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/specctra_two_resistors.kicad_pcb");
    let server = spawn_kicad_holding(
        &board,
        vec![
            live_footprint("R1", vec![live_pad("1", 101.155, 66.11, "/VBUS")]),
            // The open board contains an unrelated footprint whose reference was cleared.
            live_footprint("", vec![live_pad("1", 120.0, 80.0, "")]),
        ],
    );

    let (is_error, pads) = served_pad_call(
        server.address().to_string(),
        "get_component_pads",
        json!({ "board": board, "reference": "R1", "board_source": "live" }),
    )
    .await;
    assert!(!is_error, "{pads}");
    assert_eq!(pads["source"], "ipc");
    assert_eq!(pads["pad_count"], 1);
    assert_eq!(pads["pads"][0]["number"], "1");
    assert_eq!(pads["pads"][0]["net"], "/VBUS");

    let (is_error, position) = served_pad_call(
        server.address().to_string(),
        "get_pad_position",
        json!({ "board": board, "reference": "R1", "pad_number": "1" }),
    )
    .await;
    assert!(!is_error, "{position}");
    assert_eq!(position["source"], "ipc");
    assert_eq!(position["x"], 101.155);
    assert_eq!(position["y"], 66.11);
}

#[tokio::test]
async fn live_pad_readers_refuse_incomplete_inventory_and_keep_missing_footprint_for_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("specctra_two_resistors.kicad_pcb");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();

    for (reply, expected_fragment) in [
        (
            FootprintInventoryReply::MissingBody,
            "no GetItems response payload",
        ),
        (
            FootprintInventoryReply::UnexpectedItemType,
            "unexpected inventory item type",
        ),
        (
            FootprintInventoryReply::DocumentNotFound,
            "IRS_DOCUMENT_NOT_FOUND",
        ),
    ] {
        let server = spawn_kicad_with_inventory_reply(&board, reply);
        for (tool, args) in [
            (
                "get_component_pads",
                json!({
                    "board": board,
                    "reference": "R1",
                    "board_source": "live"
                }),
            ),
            (
                "get_component_pads",
                json!({
                    "board": board,
                    "reference": "R1"
                }),
            ),
            (
                "get_pad_position",
                json!({
                    "board": board,
                    "reference": "R1",
                    "pad_number": "1",
                    "board_source": "live"
                }),
            ),
        ] {
            let (is_error, body) = served_pad_call(server.address().to_string(), tool, args).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(
                body["error"]["kind"], "editor_unavailable",
                "{tool}: {body}"
            );
            assert_eq!(body["error"]["editor"], "pcb", "{tool}: {body}");
            assert_eq!(
                body["recovery"]["cause"], "preflight_refusal",
                "{tool}: {body}"
            );
            assert_eq!(
                body["recovery"]["mutation_outcome"], "none",
                "{tool}: {body}"
            );
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains(expected_fragment),
                "{tool}: expected '{expected_fragment}' in {body}"
            );
        }
    }

    let empty_server =
        spawn_kicad_with_inventory_reply(&board, FootprintInventoryReply::ValidEmpty);
    for (tool, args) in [
        (
            "get_component_pads",
            json!({
                "board": board,
                "reference": "R1",
                "board_source": "live"
            }),
        ),
        (
            "get_pad_position",
            json!({
                "board": board,
                "reference": "R1",
                "pad_number": "1",
                "board_source": "live"
            }),
        ),
    ] {
        let (is_error, body) =
            served_pad_call(empty_server.address().to_string(), tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert_eq!(body["error"]["field"], "reference", "{tool}: {body}");
        assert_eq!(
            body["message"], "Footprint 'R1' not found on the board open in KiCad",
            "{tool}: {body}"
        );
    }
}
