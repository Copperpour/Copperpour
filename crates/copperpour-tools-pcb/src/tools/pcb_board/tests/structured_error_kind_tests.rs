use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;

async fn served_handler(ipc_address: String) -> McpHandler {
    crate::test_handler(ServerConfig {
        ipc_address,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn call_served(
    handler: &McpHandler,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    assert!(
        result["isError"].as_bool().unwrap_or(false),
        "{name} unexpectedly succeeded: {result}"
    );
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text)
        .unwrap_or_else(|e| panic!("{name} did not return structured JSON ({e}): {text}"))
}

#[tokio::test]
async fn served_pcb_board_refusals_return_structured_error_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let handler = served_handler(String::new()).await;

    // 1. add_layer: non-canonical layer name -> invalid_argument
    let valid_board = dir.path().join("valid.kicad_pcb");
    std::fs::write(
        &valid_board,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (layers\n    (0 \"F.Cu\" signal)\n    (31 \"B.Cu\" signal)\n  )\n)\n",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "add_layer",
        json!({ "board": valid_board, "layer_name": "NotAKiCadLayer" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "invalid_argument");
    assert_eq!(err["error"]["field"], "layer_name");

    // 2. add_layer: non-board file -> malformed_file; KiCad 10 empty stub without
    //    (layers) synthesizes KiCad's default 2-layer table and accepts inner pair.
    let not_a_board = dir.path().join("not_a_board.kicad_pcb");
    std::fs::write(&not_a_board, "(kicad_sch (version 20250610))\n").unwrap();
    let err = call_served(
        &handler,
        "add_layer",
        json!({ "board": not_a_board, "layer_name": "User.5" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");

    let empty_stub = dir.path().join("empty_stub.kicad_pcb");
    std::fs::write(
        &empty_stub,
        "(kicad_pcb (version 20260206) (generator \"pcbnew\") (generator_version \"10.0\"))\n",
    )
    .unwrap();
    // Odd single inner copper layer against the default 2-layer stack is refused cleanly.
    let odd = call_served(
        &handler,
        "add_layer",
        json!({ "board": empty_stub, "layer_name": "In1.Cu" }),
    )
    .await;
    assert_eq!(odd["error"]["kind"], "invalid_argument");

    // 3. add_layer: a layer the table has, `Rescue`, which KiCad drops at its
    // next save, or a type KiCad does not give the layer -> invalid_argument,
    // nothing written
    let before = std::fs::read_to_string(&valid_board).unwrap();
    for (layer_name, layer_type, field) in [
        ("F.Cu", None, "layer_name"),
        ("Rescue", None, "layer_name"),
        ("User.1", Some("signal"), "layer_type"),
        ("Edge.Cuts", Some("front"), "layer_type"),
        ("In1.Cu", Some("user"), "layer_type"),
    ] {
        let mut arguments = json!({ "board": valid_board, "layer_name": layer_name });
        if let Some(layer_type) = layer_type {
            arguments["layer_type"] = json!(layer_type);
        }
        let err = call_served(&handler, "add_layer", arguments.clone()).await;
        assert_eq!(err["error"]["kind"], "invalid_argument", "{arguments}");
        assert_eq!(err["error"]["field"], field, "{arguments}");
        assert_eq!(std::fs::read_to_string(&valid_board).unwrap(), before);
    }

    // 4. add_layer: unbalanced (layers) block -> malformed_file
    let unbalanced_layers = dir.path().join("unbalanced_layers.kicad_pcb");
    std::fs::write(
        &unbalanced_layers,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (layers\n    (0 \"F.Cu\" signal)\n",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "add_layer",
        json!({ "board": unbalanced_layers, "layer_name": "In1.Cu" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("Unbalanced (layers) block")
    );

    // 5. set_board_size: non-segment Edge.Cuts -> plan_blocked
    let arc_outline = dir.path().join("arc_outline.kicad_pcb");
    std::fs::write(
        &arc_outline,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (gr_rect (start 0 0) (end 10 10) (layer \"Edge.Cuts\"))\n)\n",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "set_board_size",
        json!({ "board": arc_outline, "width": 50.0, "height": 40.0 }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "plan_blocked");
    assert_eq!(err["error"]["operation"], "set_board_size");

    // 6. get_board_extents: missing file -> file_not_found; malformed file -> malformed_file
    let missing = dir.path().join("does_not_exist.kicad_pcb");
    let err = call_served(
        &handler,
        "get_board_extents",
        json!({ "board": missing, "board_source": "saved" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "file_not_found");

    let malformed = dir.path().join("malformed.kicad_pcb");
    std::fs::write(&malformed, "(kicad_pcb (unclosed").unwrap();
    let err = call_served(
        &handler,
        "get_board_extents",
        json!({ "board": malformed, "board_source": "saved" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");

    // 7. get_layer_list: missing file -> file_not_found; missing (layers) -> malformed_file
    let err = call_served(
        &handler,
        "get_layer_list",
        json!({ "board": missing, "board_source": "saved" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "file_not_found");

    let no_layers = dir.path().join("no_layers.kicad_pcb");
    std::fs::write(
        &no_layers,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "get_layer_list",
        json!({ "board": no_layers, "board_source": "saved" }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");

    // 8. add_zone: invalid pad_connection, < 3 points, undeclared legacy net -> invalid_argument
    let err = call_served(
        &handler,
        "add_zone",
        json!({
            "board": valid_board,
            "net_name": "GND",
            "layer": "F.Cu",
            "pad_connection": "bogus",
            "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}]
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "invalid_argument");
    assert_eq!(err["error"]["field"], "pad_connection");

    let err = call_served(
        &handler,
        "add_zone",
        json!({
            "board": valid_board,
            "net_name": "GND",
            "layer": "F.Cu",
            "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}]
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "invalid_argument");
    assert_eq!(err["error"]["field"], "points");

    let legacy_board = dir.path().join("legacy.kicad_pcb");
    std::fs::write(
        &legacy_board,
        "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 1 \"VCC\")\n)\n",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "add_zone",
        json!({
            "board": legacy_board,
            "net_name": "GND",
            "layer": "F.Cu",
            "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}]
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "invalid_argument");
    assert_eq!(err["error"]["field"], "net_name");

    // 9. import_svg_logo: SVG with no fillable <path> elements -> invalid_argument
    let empty_svg = dir.path().join("empty.svg");
    std::fs::write(
        &empty_svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"></svg>",
    )
    .unwrap();
    let err = call_served(
        &handler,
        "import_svg_logo",
        json!({ "board": valid_board, "svg": empty_svg, "width_mm": 10.0 }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "invalid_argument");
    assert_eq!(err["error"]["field"], "svg");

    // 10. add_mounting_hole: malformed library footprint -> malformed_file (resolved .kicad_mod path);
    //     missing board -> file_not_found; malformed board -> malformed_file; concurrent edit -> conflict
    let hole_dir = dir.path().join("hole_lib");
    let pretty = hole_dir.join("MountingHole.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let bad_mod = pretty.join("MountingHole_2.2mm_M2.kicad_mod");
    std::fs::write(&bad_mod, "(footprint (broken").unwrap();
    std::fs::write(
        hole_dir.join("fp-lib-table"),
        "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
    )
    .unwrap();
    let hole_board = hole_dir.join("board.kicad_pcb");
    std::fs::write(&hole_board, "(kicad_pcb (version 20241229))\n").unwrap();
    let err = call_served(
        &handler,
        "add_mounting_hole",
        json!({
            "board": hole_board,
            "x": 10.0,
            "y": 10.0,
            "drill_diameter": 2.2,
            "reference": "H1"
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");
    assert!(
        err["error"]["path"]
            .as_str()
            .unwrap_or("")
            .ends_with("MountingHole_2.2mm_M2.kicad_mod"),
        "{err}"
    );

    let err = call_served(
        &handler,
        "add_mounting_hole",
        json!({
            "board": missing,
            "x": 10.0,
            "y": 10.0,
            "drill_diameter": 2.2,
            "reference": "H1"
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "file_not_found");

    let err = call_served(
        &handler,
        "add_mounting_hole",
        json!({
            "board": malformed,
            "x": 10.0,
            "y": 10.0,
            "drill_diameter": 2.2,
            "reference": "H1"
        }),
    )
    .await;
    assert_eq!(err["error"]["kind"], "malformed_file");

    let conflict_board = dir.path().join("conflict_hole.kicad_pcb");
    let original = "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n";
    let concurrent = "(kicad_pcb (version 20241229) (generator \"pcbnew\") (net 0 \"\"))\n";
    std::fs::write(&conflict_board, original).unwrap();
    crate::tools::write_hook::set(concurrent.to_string());
    let err = call_served(
        &handler,
        "add_mounting_hole",
        json!({
            "board": conflict_board,
            "x": 10.0,
            "y": 10.0,
            "drill_diameter": 2.2,
            "reference": "H1"
        }),
    )
    .await;
    assert!(!crate::tools::write_hook::armed());
    assert_eq!(err["error"]["kind"], "conflict");
    assert_eq!(
        err["error"]["paths"],
        json!([conflict_board.display().to_string()])
    );
    assert_eq!(
        std::fs::read_to_string(&conflict_board).unwrap(),
        concurrent
    );

    // 11. list_zones (pcb_board_zones): missing board -> file_not_found
    let err = call_served(&handler, "list_zones", json!({ "board": missing })).await;
    assert_eq!(err["error"]["kind"], "file_not_found");
}

#[tokio::test]
async fn direct_write_gates_and_readback_return_structured_kinds() {
    use crate::test_support::MockIpcServer;
    use board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};

    let dir = tempfile::tempdir().unwrap();
    let board = mounting_hole_tests::blank_board(dir.path());

    // 1. add_zone_impl with missing 'points' array -> invalid_argument
    let ctx = ctx_talking_to(String::new());
    let missing_points = add_zone_impl(
        &json!({ "board": board, "net_name": "GND", "layer": "F.Cu" }),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&missing_points).as_deref(),
        Some("invalid_argument")
    );

    // 2. refuse_if_board_open_in_kicad when exact board is open -> conflict
    let open_server = spawn_kicad_holding_board(&board, |_| None);
    let open_ctx = ctx_talking_to(open_server.address().to_string());
    let refusal = refuse_if_board_open_in_kicad(&open_ctx, &board, "test edit")
        .await
        .unwrap()
        .expect("open board must refuse");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&refusal).as_deref(),
        Some("conflict")
    );

    // 3. attempt_ipc_write_in: LiveBoard::Unserved (NoPcbEditor & OpenDocumentsUnimplemented) -> editor_unavailable + recovery
    for status_code in [ApiStatusCode::AsUnhandled, ApiStatusCode::AsUnimplemented] {
        let unserved_server = MockIpcServer::spawn("unserved-write-kind", move |_| ApiResponse {
            status: Some(ApiResponseStatus {
                status: status_code as i32,
                error_message: format!("status {status_code:?}"),
            }),
            header: None,
            message: None,
        });
        let unserved_ctx = ctx_talking_to(unserved_server.address().to_string());
        let BoardWrite::Refused(res) = attempt_ipc_write(&unserved_ctx, &board, "zone", |_| Ok(()))
            .await
            .unwrap()
        else {
            panic!("expected refused for {status_code:?}");
        };
        let parsed: serde_json::Value =
            serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
        assert_eq!(parsed["error"]["kind"], "editor_unavailable");
        assert!(parsed["recovery"].is_object());
    }

    // 4. attempt_ipc_write_in: LiveBoard::Rejected -> handler_error + recovery
    let reject_server = spawn_kicad_holding_board(&board, |_| None);
    let reject_ctx = ctx_talking_to(reject_server.address().to_string());
    let BoardWrite::Refused(res) = attempt_ipc_write::<(), _>(&reject_ctx, &board, "zone", |_| {
        Err(anyhow::anyhow!("synthetic rejection"))
    })
    .await
    .unwrap() else {
        panic!("expected refused for rejected write");
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
    assert_eq!(parsed["error"]["kind"], "handler_error");
    assert!(parsed["recovery"].is_object());

    // 5. preflight_refusal_result with None kind -> plan_blocked (with recovery when kicad_status present)
    let mut refusal = copperpour_ipc::PreflightRefusal::new(
        copperpour_ipc::PreflightCause::CheckIncomplete,
        "incomplete check",
    );
    refusal.kicad_status = Some("AS_BUSY".to_string());
    let res = preflight_refusal_result("zone", &refusal, None);
    let parsed: serde_json::Value =
        serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
    assert_eq!(parsed["error"]["kind"], "plan_blocked");
    assert!(parsed["recovery"].is_object());

    // 6. verify_mounting_hole_readback: unreadable, absent, ambiguous -> mutation_outcome_uncertain
    let missing_path = dir.path().join("gone.kicad_pcb");
    let err = verify_mounting_hole_readback(&missing_path, "H1").unwrap_err();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&err).as_deref(),
        Some("mutation_outcome_uncertain")
    );

    let absent_err = verify_mounting_hole_readback(&board, "H99").unwrap_err();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&absent_err).as_deref(),
        Some("mutation_outcome_uncertain")
    );

    let dup_board = dir.path().join("dup.kicad_pcb");
    std::fs::write(
        &dup_board,
        "(kicad_pcb (version 20241229)\n  (footprint \"MountingHole:M2\" (property \"Reference\" \"H1\"))\n  (footprint \"MountingHole:M2\" (property \"Reference\" \"H1\"))\n)\n",
    )
    .unwrap();
    let dup_err = verify_mounting_hole_readback(&dup_board, "H1").unwrap_err();
    assert_eq!(
        crate::mcp::error::extract_error_kind(&dup_err).as_deref(),
        Some("mutation_outcome_uncertain")
    );
}
