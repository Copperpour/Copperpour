use super::*;

/// Through the served dispatch, KiCad 10.0.8's own report of four stock
/// footprints (#254). J1, J2 and H1 are as the library ships them and
/// plan nothing. H2 had its position-file and BOM exclusions cleared on
/// the board. A refresh keeps them, as KiCad's update dialog does by
/// default, so nothing is planned; `reset_fabrication_attributes` sets
/// them again and plans exactly that.
#[tokio::test]
async fn served_dry_run_plans_only_real_library_differences() {
    // The mock answers a 2-layer stack, as KiCad did for this board.
    let enabled_layers = kiapi::board::commands::BoardEnabledLayersResponse::decode(
        include_bytes!("../../../../tests/fixtures/issue_254_enabled_layers.ipc.bin").as_slice(),
    )
    .unwrap();
    assert_eq!(enabled_layers.copper_layer_count, 2);
    let (_temp, board) = libraries_project(&ISSUE_254_LIBRARIES);
    let footprints = ISSUE_254_CAPTURES
        .iter()
        .map(|(_, bytes)| prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: bytes.to_vec(),
        })
        .collect();
    let mock = spawn_planner_mock_keeping(&board, footprints, false, true);
    let handler = served(mock.kicad.address()).await;

    let body = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["selected"]["planned"], 4, "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 4, "{body}");
    assert_eq!(body["coverage"]["changed"]["planned"], 0, "{body}");

    let body = result_json(
        &served_call(
            &handler,
            serde_json::json!({ "board": board, "reset_fabrication_attributes": true }),
        )
        .await,
    );
    assert_eq!(body["status"], "ready", "{body}");
    assert_eq!(body["coverage"]["selected"]["planned"], 4, "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 3, "{body}");
    assert_eq!(body["coverage"]["changed"]["planned"], 1, "{body}");
    let changes = body["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{body}");
    assert_eq!(changes[0]["reference"], "H2");
    assert_eq!(
        changes[0]["changed_domains"],
        serde_json::json!(["attributes"])
    );
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
}

/// KiCad's stock `TestPoint_THTPad_D2.0mm_Drill1.0mm` placed twice, as
/// KiCad 10.0.8 reported it over IPC. Provenance is in
/// `testpoint_circle_ipc.README.md`.
const TESTPOINT_CIRCLE_CAPTURES: [(&str, &[u8]); 2] = [
    (
        "TP1",
        include_bytes!("../../../../tests/fixtures/testpoint_circle_tp1.ipc.bin"),
    ),
    (
        "TP2",
        include_bytes!("../../../../tests/fixtures/testpoint_circle_tp2.ipc.bin"),
    ),
];

const TESTPOINT_LIBRARY: [(&str, &str, &str); 1] = [(
    "TestPoint",
    "TestPoint_THTPad_D2.0mm_Drill1.0mm",
    include_str!("../../../../tests/fixtures/testpoint_thtpad_d2.0mm_drill1.0mm_kicad10.kicad_mod"),
)];

fn testpoint_refresh(
    reference: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
) {
    let (_, bytes) = TESTPOINT_CIRCLE_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == reference)
        .unwrap();
    let current = kiapi::board::types::FootprintInstance::decode(*bytes).unwrap();
    refresh_from_library(current, &TESTPOINT_LIBRARY)
}

/// The stock test point's silkscreen circle has its radius point below
/// the centre, `(end 0 1.2)`, and KiCad keeps that point, turned with the
/// footprint: TP2 is at 90°. The update built from the library holds the
/// same points, so neither plans a graphics change.
#[test]
fn stock_test_points_keep_their_circles_radius_points() {
    for (reference, expected) in [
        (
            "TP1",
            [
                [120_000_000, 80_000_000, 120_000_000, 81_200_000],
                [120_000_000, 80_000_000, 121_500_000, 80_000_000],
            ],
        ),
        (
            "TP2",
            [
                [130_000_000, 80_000_000, 130_000_000, 78_500_000],
                [130_000_000, 80_000_000, 131_200_000, 80_000_000],
            ],
        ),
    ] {
        let (current, updated) = testpoint_refresh(reference);
        assert_eq!(
            circle_points(&current),
            expected,
            "{reference} as KiCad holds it"
        );
        assert_eq!(circle_points(&updated), expected, "{reference} as built");
        assert!(!graphics_changed(&current, &updated), "{reference}");
    }
}

/// Through the served dispatch, the two stock test points just placed
/// from their library dry-run to `noop`.
#[tokio::test]
async fn served_dry_run_of_stock_test_points_is_noop() {
    let (_temp, board) = libraries_project(&TESTPOINT_LIBRARY);
    let footprints = TESTPOINT_CIRCLE_CAPTURES
        .iter()
        .map(|(_, bytes)| prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: bytes.to_vec(),
        })
        .collect();
    let mock = spawn_planner_mock_keeping(&board, footprints, false, true);
    let handler = served(mock.kicad.address()).await;

    let body = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
    assert_eq!(body["status"], "noop", "{body}");
    assert_eq!(body["coverage"]["unchanged"]["planned"], 2, "{body}");
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
}

#[tokio::test]
async fn apply_without_a_reviewed_revision_is_rejected_before_ipc() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20240108))").unwrap();

    let result = handle_update_footprints_from_library(
        &serde_json::json!({ "board": board, "dry_run": false }),
        &test_context(""),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    let text = match result.content.first().unwrap() {
        crate::mcp::protocol::ToolContent::Text { text } => text,
        _ => unreachable!(),
    };
    assert!(text.contains("expected_plan_revision"));
}

#[tokio::test]
async fn unreachable_ipc_returns_a_non_mutating_conflict_response() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    let before = "(kicad_pcb (version 20240108))";
    std::fs::write(&board, before).unwrap();

    let result = handle_update_footprints_from_library(
        &serde_json::json!({ "board": board }),
        &test_context(""),
    )
    .await
    .unwrap();

    assert!(!result.is_error);
    let response = result_json(&result);
    assert_eq!(response["status"], "conflict");
    assert_eq!(response["coverage"]["transport"], "live_kicad_ipc");
    assert!(response["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("live-IPC-only"));
    assert_eq!(std::fs::read_to_string(board).unwrap(), before);
}

/// #102: KiCad's captured `GND` pour and rule area (`issue_474_ipc.README.md`)
/// mark only `GND` as routed copper, as `update_pcb_from_schematic` counts
/// them (#779), so a removed pad on `SIG` is not reported "with routed
/// copper". A pour whose net cannot be read still marks every net.
#[test]
fn a_pour_marks_only_its_own_net_as_routed() {
    use kiapi::common::types::KiCadObjectType as ObjectType;
    const GND_POUR: &[u8] =
        include_bytes!("../../../../tests/fixtures/issue_474_copper_zone_0.ipc.bin");
    const RULE_AREA: &[u8] = include_bytes!("../../../../tests/fixtures/issue_474_zone_0.ipc.bin");
    let zone = |bytes: &[u8]| prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.Zone".to_string(),
        value: bytes.to_vec(),
    };
    let mut netless = kiapi::board::types::Zone::decode(GND_POUR).unwrap();
    let Some(kiapi::board::types::zone::Settings::CopperSettings(copper)) =
        netless.settings.as_mut()
    else {
        panic!("the captured pour is a copper zone");
    };
    copper.net = None;
    let netless = zone(&netless.encode_to_vec());

    let routed = |zones: Vec<prost_types::Any>| {
        let kicad = crate::test_support::MockIpcServer::spawn("routed-nets", move |request| {
            let message = request.message.expect("request message");
            if message.type_url.ends_with("GetItems") {
                let command =
                    kiapi::common::commands::GetItems::decode(message.value.as_slice()).unwrap();
                let items = if command.types == [ObjectType::KotPcbTrace as i32] {
                    vec![builders::pack_any(
                        &kiapi::board::types::Track {
                            net: Some(builders::net("VCC", 1)),
                            ..Default::default()
                        },
                        "kiapi.board.types.Track",
                    )]
                } else if command.types == [ObjectType::KotPcbZone as i32] {
                    zones.clone()
                } else {
                    Vec::new()
                };
                api_reply(builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ))
            } else if message.type_url.ends_with("GetNets") {
                api_reply(builders::pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![
                            builders::net("VCC", 1),
                            builders::net("GND", 2),
                            builders::net("SIG", 3),
                        ],
                    },
                    "kiapi.board.commands.NetsResponse",
                ))
            } else {
                panic!("unexpected request {}", message.type_url)
            }
        });
        let client = copperpour_ipc::KiCadIpcClient::new(kicad.address().to_string());
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    "poured.kicad_pcb".to_string(),
                ),
            ),
            project: None,
        };
        snapshot_routed_nets(&client, document).unwrap()
    };

    assert_eq!(
        routed(vec![zone(GND_POUR), zone(RULE_AREA)]),
        BTreeSet::from(["GND".to_string(), "VCC".to_string()])
    );
    assert_eq!(
        routed(vec![zone(GND_POUR), netless]),
        BTreeSet::from(["GND", "SIG", "VCC"].map(String::from))
    );
}
