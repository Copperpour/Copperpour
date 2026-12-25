use super::*;
use serde_json::json;

async fn served_call(name: &str, arguments: serde_json::Value) -> (bool, serde_json::Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-741.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 741,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(text)
        .unwrap_or_else(|_| panic!("{name} returned non-JSON body: {text}"));
    (is_error, parsed)
}

fn write_project_lib(dir: &Path, lib_name: &str, fp_name: &str, content: &str) {
    let pretty = dir.join(format!("{lib_name}.pretty"));
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join(format!("{fp_name}.kicad_mod")), content).unwrap();
    std::fs::write(
        dir.join("fp-lib-table"),
        format!(
            "(fp_lib_table\n  (version 7)\n  (lib (name \"{lib_name}\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{lib_name}.pretty\")(options \"\")(descr \"\"))\n)\n"
        ),
    )
    .unwrap();
}

const MINIMAL_BOARD: &str = "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n  (net 0 \"\")\n  (footprint \"Resistor_SMD:R_0603_1608Metric\"\n    (layer \"F.Cu\")\n    (at 10 20)\n    (property \"Reference\" \"R1\" (at 0 0) (layer \"F.SilkS\"))\n    (pad \"1\" smd rect (at -0.8 0) (size 0.8 0.9) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\"))\n  )\n)\n";

#[tokio::test]
async fn place_component_refusals_report_structured_error_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    std::fs::write(&board, MINIMAL_BOARD).unwrap();

    // Bad Library:Footprint syntax -> invalid_argument
    let (is_error, body) = served_call(
        "place_component",
        json!({
            "board": board,
            "footprint": "NoColonSyntax",
            "reference": "R2",
            "x": 10.0,
            "y": 10.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "footprint");

    // Unresolved library footprint -> file_not_found
    let (is_error, body) = served_call(
        "place_component",
        json!({
            "board": board,
            "footprint": "NoSuchLib741:NoSuchPart741",
            "reference": "R2",
            "x": 10.0,
            "y": 10.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "file_not_found");
    assert_eq!(body["error"]["path"], "NoSuchLib741:NoSuchPart741");
    assert_eq!(body["error"]["absolute_path"], "");

    // Malformed library .kicad_mod -> malformed_file
    write_project_lib(tmp.path(), "Broken741", "BadFp", "(footprint \"BadFp\"");
    let (is_error, body) = served_call(
        "place_component",
        json!({
            "board": board,
            "footprint": "Broken741:BadFp",
            "reference": "R2",
            "x": 10.0,
            "y": 10.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "malformed_file");

    // Closed-board B.Cu placement of footprint with unsupported 3D model -> plan_blocked
    write_project_lib(
        tmp.path(),
        "BackModel741",
        "WithModel",
        "(footprint \"WithModel\"\n  (layer \"F.Cu\")\n  (property \"Reference\" \"REF**\" (at 0 0) (layer \"F.SilkS\"))\n  (property \"Value\" \"WithModel\" (at 0 1) (layer \"F.Fab\"))\n  (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n  (model \"foo.step\" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))\n)\n",
    );
    let (is_error, body) = served_call(
        "place_component",
        json!({
            "board": board,
            "footprint": "BackModel741:WithModel",
            "reference": "R2",
            "x": 10.0,
            "y": 10.0,
            "layer": "B.Cu"
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "plan_blocked");
    assert_eq!(body["error"]["operation"], "place_component");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), MINIMAL_BOARD);
}

#[test]
fn a_board_footprint_without_a_library_nickname_is_not_blamed_on_an_argument() {
    // KiCad 10.0.8 loads and resaves `(footprint "R_0603_1608Metric" …)`
    // unchanged, so duplicate_component can read such an id off the board.
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    let refusal = read_footprint_source_or_error("R_0603_1608Metric", &board, None)
        .expect_err("an id without a nickname resolves to no library");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&refusal).as_deref(),
        Some("file_not_found")
    );
    let refusal = read_footprint_source_or_error("R_0603_1608Metric", &board, Some("footprint"))
        .expect_err("a caller-supplied id without a nickname is refused");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&refusal).as_deref(),
        Some("invalid_argument")
    );
}

#[tokio::test]
async fn closed_board_unusable_refusal_reports_malformed_file_across_callers() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("broken.kicad_pcb");
    let broken = "(not_a_kicad_pcb (version 1))\n";
    std::fs::write(&board, broken).unwrap();

    let (is_error, body) = served_call(
        "move_component",
        json!({
            "board": board,
            "reference": "R1",
            "x": 20.0,
            "y": 30.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "malformed_file");
    assert_eq!(body["error"]["path"], board.display().to_string());
    assert_eq!(std::fs::read_to_string(&board).unwrap(), broken);
}

#[tokio::test]
async fn repair_corrupted_footprints_without_live_kicad_reports_editor_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    std::fs::write(&board, MINIMAL_BOARD).unwrap();

    let (is_error, body) =
        served_call("repair_corrupted_footprints", json!({ "board": board })).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "editor_unavailable");
    assert_eq!(body["error"]["editor"], "pcb");
}

#[tokio::test]
async fn saved_pad_queries_report_structured_error_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    std::fs::write(&board, MINIMAL_BOARD).unwrap();

    // Missing footprint -> invalid_argument
    let (is_error, body) = served_call(
        "get_component_pads",
        json!({ "board": board, "reference": "U99" }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "reference");

    // Missing pad -> invalid_argument
    let (is_error, body) = served_call(
        "get_pad_position",
        json!({ "board": board, "reference": "R1", "pad_number": "99" }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "pad_number");

    // Malformed saved pads: missing (at), invalid (at), unreadable pad number
    for (label, pad_sexp) in [
        (
            "missing_at",
            "(pad \"1\" smd rect (size 0.8 0.9) (layers \"F.Cu\"))",
        ),
        (
            "invalid_at",
            "(pad \"1\" smd rect (at not_a_num) (size 0.8 0.9) (layers \"F.Cu\"))",
        ),
        (
            "unreadable_number",
            "(pad (nested) smd rect (at 0 0) (size 0.8 0.9) (layers \"F.Cu\"))",
        ),
    ] {
        let bad_board = tmp.path().join(format!("{label}.kicad_pcb"));
        std::fs::write(
            &bad_board,
            format!(
                "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n  (footprint \"Resistor_SMD:R_0603_1608Metric\"\n    (layer \"F.Cu\")\n    (at 10 20)\n    (property \"Reference\" \"R1\" (at 0 0) (layer \"F.SilkS\"))\n    {pad_sexp}\n  )\n)\n"
            ),
        )
        .unwrap();
        let (is_error, body) = served_call(
            "get_component_pads",
            json!({ "board": bad_board, "reference": "R1" }),
        )
        .await;
        assert!(is_error, "{label}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{label}: {body}");
        assert_eq!(body["error"]["path"], bad_board.display().to_string());
    }
}

#[tokio::test]
async fn place_array_and_align_components_report_structured_error_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("board.kicad_pcb");
    std::fs::write(&board, MINIMAL_BOARD).unwrap();

    // place_array: count overflow -> invalid_argument
    let (is_error, body) = served_call(
        "place_component_array",
        json!({
            "board": board,
            "footprint": "Lib:Fp",
            "start_x": 0.0,
            "start_y": 0.0,
            "count_x": u64::MAX,
            "count_y": 2,
            "spacing_x": 5.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "count_x");

    // place_array: zero count -> invalid_argument
    let (is_error, body) = served_call(
        "place_component_array",
        json!({
            "board": board,
            "footprint": "Lib:Fp",
            "start_x": 0.0,
            "start_y": 0.0,
            "count_x": 2,
            "count_y": 0,
            "spacing_x": 5.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "count_y");

    // place_array: ref_start overflow -> invalid_argument
    let (is_error, body) = served_call(
        "place_component_array",
        json!({
            "board": board,
            "footprint": "Lib:Fp",
            "start_x": 0.0,
            "start_y": 0.0,
            "count_x": 2,
            "count_y": 1,
            "spacing_x": 5.0,
            "ref_start": u64::MAX
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "ref_start");

    // place_array: valid footprint, unreachable IPC -> editor_unavailable via ipc_failure_result
    write_project_lib(
        tmp.path(),
        "ArrayLib741",
        "R",
        "(footprint \"R\"\n  (layer \"F.Cu\")\n  (property \"Reference\" \"REF**\" (at 0 0) (layer \"F.SilkS\"))\n  (property \"Value\" \"R\" (at 0 1) (layer \"F.Fab\"))\n  (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n)\n",
    );
    let (is_error, body) = served_call(
        "place_component_array",
        json!({
            "board": board,
            "footprint": "ArrayLib741:R",
            "start_x": 0.0,
            "start_y": 0.0,
            "count_x": 2,
            "count_y": 1,
            "spacing_x": 5.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "editor_unavailable");

    // align_components: empty references -> invalid_argument
    let (is_error, body) = served_call(
        "align_components",
        json!({ "board": board, "references": [], "axis": "x", "value": 10.0 }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "references");

    // align_components: non-string reference -> invalid_argument (schema validates element)
    let (is_error, body) = served_call(
        "align_components",
        json!({ "board": board, "references": ["R1", 42], "axis": "x", "value": 10.0 }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "references[1]");

    // Direct handler check for the in-handler non-string reference guard
    let direct = handle_align_components(
        &json!({ "board": board, "references": ["R1", 42], "axis": "x", "value": 10.0 }),
        &crate::tools::ToolContext::<crate::tools::Standalone>::new(
            Default::default(),
            std::sync::Arc::new(crate::tools::ToolRouter::empty()),
        ),
    )
    .await
    .unwrap();
    assert!(direct.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&direct).as_deref(),
        Some("invalid_argument")
    );

    // align_components: invalid axis -> invalid_argument
    let (is_error, body) = served_call(
        "align_components",
        json!({ "board": board, "references": ["R1"], "axis": "z", "value": 10.0 }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "axis");

    // align_components: unreachable IPC -> editor_unavailable via ipc_failure_result
    let (is_error, body) = served_call(
        "align_components",
        json!({ "board": board, "references": ["R1"], "axis": "x", "value": 10.0 }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "editor_unavailable");
}

#[tokio::test]
async fn missing_board_reports_file_not_found_across_closed_board_placement_tools() {
    let tmp = tempfile::tempdir().unwrap();
    write_project_lib(
        tmp.path(),
        "MissingBoard1025",
        "R",
        "(footprint \"R\"\n  (layer \"F.Cu\")\n  (property \"Reference\" \"REF**\" (at 0 0) (layer \"F.SilkS\"))\n  (property \"Value\" \"R\" (at 0 1) (layer \"F.Fab\"))\n  (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n)\n",
    );
    let missing = tmp.path().join("does-not-exist.kicad_pcb");
    let expected_path = missing.display().to_string();

    let cases: [(&str, serde_json::Value); 7] = [
        (
            "move_component",
            json!({ "board": missing, "reference": "R1", "x": 10.0, "y": 20.0 }),
        ),
        (
            "move_component",
            json!({ "board": missing, "reference": "R1", "x": 10.0, "y": 20.0, "dry_run": true }),
        ),
        (
            "rotate_component",
            json!({ "board": missing, "reference": "R1", "rotation": 90.0 }),
        ),
        (
            "set_component_placements",
            json!({
                "board": missing,
                "placements": [{ "reference": "R1", "x": 10.0, "y": 20.0, "rotation": 0.0 }]
            }),
        ),
        (
            "flip_component",
            json!({ "board": missing, "reference": "R1", "layer": "B.Cu" }),
        ),
        (
            "flip_component",
            json!({ "board": missing, "reference": "R1", "layer": "B.Cu", "dry_run": true }),
        ),
        (
            "place_component",
            json!({
                "board": missing,
                "footprint": "MissingBoard1025:R",
                "reference": "R1",
                "x": 10.0,
                "y": 20.0
            }),
        ),
    ];

    for (tool, args) in cases {
        let (is_error, body) = served_call(tool, args).await;
        assert!(is_error, "{tool} should error on missing board: {body}");
        assert_eq!(
            body["error"]["kind"], "file_not_found",
            "{tool} returned wrong error kind: {body}"
        );
        assert_eq!(
            body["error"]["path"], expected_path,
            "{tool} omitted board path: {body}"
        );
        assert!(
            body["error"]["absolute_path"]
                .as_str()
                .is_some_and(|p| !p.is_empty()),
            "{tool} omitted absolute_path: {body}"
        );
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("Nothing was modified")),
            "{tool} omitted safe-retry state in message: {body}"
        );
    }
    assert!(
        !missing.exists(),
        "missing board path must not be created on refusal"
    );
}

#[tokio::test]
async fn place_component_malformed_closed_board_reports_malformed_file() {
    let tmp = tempfile::tempdir().unwrap();
    write_project_lib(
        tmp.path(),
        "MalformedBoard1025",
        "R",
        "(footprint \"R\"\n  (layer \"F.Cu\")\n  (property \"Reference\" \"REF**\" (at 0 0) (layer \"F.SilkS\"))\n  (property \"Value\" \"R\" (at 0 1) (layer \"F.Fab\"))\n  (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))\n)\n",
    );
    let board = tmp.path().join("broken.kicad_pcb");
    let broken = "(not_a_kicad_pcb (version 1))\n";
    std::fs::write(&board, broken).unwrap();

    let (is_error, body) = served_call(
        "place_component",
        json!({
            "board": board,
            "footprint": "MalformedBoard1025:R",
            "reference": "R1",
            "x": 10.0,
            "y": 20.0
        }),
    )
    .await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], board.display().to_string());
    assert_eq!(std::fs::read_to_string(&board).unwrap(), broken);
}

#[test]
fn closed_board_read_refusals_do_not_swallow_writer_errors() {
    let path = Path::new("board.kicad_pcb");

    for kind in [
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied,
    ] {
        let writer = ClosedBoardError::Io(copperpour_sexp::SexpError::Io(kind.into()).into());
        assert!(writer.into_result(path).is_err(), "writer: {kind}");
    }

    let conflict = ClosedBoardError::Io(
        copperpour_sexp::SexpError::Conflict {
            path: path.to_path_buf(),
        }
        .into(),
    );
    assert!(
        conflict.into_result(path).is_err(),
        "revision conflicts must still bubble to dispatch"
    );

    let readback = ClosedBoardError::Io(
        copperpour_sexp::SexpError::ReadbackMismatch {
            path: path.to_path_buf(),
        }
        .into(),
    );
    assert!(
        readback.into_result(path).is_err(),
        "readback mismatches must still bubble to dispatch as uncertain"
    );
}

/// #1881: every tool that reads one placed footprint through the shared
/// inventory works beside a footprint with an empty reference. That read
/// follows a live placement too, so `place_component` answered that nothing
/// was written after KiCad had placed the part.
#[tokio::test]
async fn an_unreferenced_footprint_does_not_block_placement_or_later_edits() {
    use crate::test_support::{ok_json, result_json, served_call};
    use crate::tools::pcb_board::board_mock::{ItemStore, listed_item, spawn_kicad_holding_items};
    use copperpour_ipc::proto::kiapi::common::types::KiCadObjectType;
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let unreferenced = listed_item(KiCadObjectType::KotPcbFootprint, "logo-kiid");
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![unreferenced.clone()],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    for (tool, mut arguments) in [
        (
            "place_component",
            json!({ "footprint": "Resistor_SMD:R_0805_2012Metric", "x": 10.0, "y": 20.0 }),
        ),
        ("set_placed_footprint_models", json!({ "mode": "inspect" })),
        (
            "set_footprint_field",
            json!({ "name": "MPN", "value": "X-1" }),
        ),
        ("set_pad_net", json!({ "pad_number": "1", "net_name": "" })),
    ] {
        arguments["board"] = json!(board);
        arguments["reference"] = json!("R1");
        ok_json(&served_call(&handler, tool, arguments).await);
    }
    // An empty reference picks no footprint, not the unreferenced one.
    for (tool, arguments) in [
        (
            "set_footprint_field",
            json!({ "board": board, "reference": "", "name": "MPN", "value": "X-1" }),
        ),
        (
            "set_pad_net",
            json!({ "board": board, "reference": "", "pad_number": "1", "net_name": "" }),
        ),
    ] {
        let body = result_json(&served_call(&handler, tool, arguments).await);
        assert_eq!(body["message"], "Footprint '' not found", "{tool}: {body}");
    }
    let held = store.lock().unwrap();
    assert_eq!(held.items.len(), 2);
    assert_eq!(held.items[0], unreferenced);
}

/// #1794: what Copperpour refuses on a live board is typed and names the
/// argument at fault, changes nothing, and is no issue report.
#[tokio::test]
async fn live_footprint_tools_type_copperpours_own_refusals() {
    use crate::test_support::{RecordingCaptureSink, ok_json, result_json, served_call};
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reports = RecordingCaptureSink::install(&handler);
    let r1 = json!({
        "board": board, "footprint": "Resistor_SMD:R_0805_2012Metric",
        "reference": "R1", "x": 10.0, "y": 20.0
    });
    ok_json(&served_call(&handler, "place_component", r1).await);

    let list = |reference| json!({ "board": board, "reference": reference });
    let edit = |reference| {
        json!({
            "board": board, "reference": reference, "uuid": "no-such-graphic",
            "points": [{"x": 0, "y": 0}, {"x": 1, "y": 0}, {"x": 1, "y": 1}]
        })
    };
    let duplicate = |reference, new_reference| {
        json!({
            "board": board, "reference": reference, "new_reference": new_reference,
            "x": 30.0, "y": 20.0
        })
    };
    let missing = json!({
        "kind": "invalid_argument", "field": "reference", "reason": "Footprint 'R9' not found"
    });
    let taken = "footprint reference 'R1' already exists on the board";
    let no_graphic = "graphic 'no-such-graphic' not found on footprint 'R1' — call \
                      list_board_footprint_graphics for the UUIDs it does have";
    for (tool, arguments, error) in [
        ("list_board_footprint_graphics", list("R9"), missing.clone()),
        ("edit_board_footprint_graphic", edit("R9"), missing.clone()),
        ("duplicate_component", duplicate("R9", "R2"), missing),
        (
            "duplicate_component",
            duplicate("R1", "R1"),
            json!({ "kind": "invalid_argument", "field": "new_reference", "reason": taken }),
        ),
        (
            "edit_board_footprint_graphic",
            edit("R1"),
            json!({
                "kind": "plan_blocked", "operation": "edit_board_footprint_graphic",
                "reasons": [no_graphic]
            }),
        ),
    ] {
        let result = served_call(&handler, tool, arguments).await;
        let body = result_json(&result);
        assert!(result.is_error, "{tool}: {body}");
        assert_eq!(body["error"], error, "{tool}: {body}");
        assert_eq!(body["recovery"]["cause"], "preflight_refusal", "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
    }
    let held = store.lock().unwrap();
    assert_eq!((held.creates, held.updates), (1, 0));
    assert!(reports.captured().is_empty(), "{:?}", reports.captured());
}
