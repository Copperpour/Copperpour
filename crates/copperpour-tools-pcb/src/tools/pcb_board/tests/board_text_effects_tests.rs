//! `add_board_text` file/IPC thickness parity and `thickness`/`mirror`/`bold`/`italic` (#41).
use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::sync::{Arc, Mutex};

const KICAD_BOARD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");

async fn call_served(
    handler: &McpHandler,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 41,
            "method": "tools/call",
            "params": {
                "name": "add_board_text",
                "arguments": arguments
            }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("JSON-RPC result");
    let is_error = result["isError"] == json!(true);
    let text = result["content"][0]["text"].as_str().unwrap();
    let body = serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }));
    (is_error, body)
}

async fn make_handler(ipc_address: String) -> McpHandler {
    crate::test_handler(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address,
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

fn spawn_recording_board_text_kicad(
    board: &std::path::Path,
    captured: Arc<Mutex<Vec<kiapi::board::types::BoardText>>>,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board, move |command| {
        let name = command.type_url.rsplit('.').next().unwrap();
        if name != "CreateItems" {
            return None;
        }
        let req = kiapi::common::commands::CreateItems::decode(command.value.as_slice()).unwrap();
        for item in &req.items {
            if item.type_url.ends_with("BoardText") {
                let bt = kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
                captured.lock().unwrap().push(bt);
            }
        }
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::CreateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                created_items: req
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
        ))
    })
}

/// Issue #41: at size 2.0 with no explicit thickness, file and IPC paths
/// must agree on 0.30 mm (size * 0.15), not 0.15 mm on file vs 0.30 mm on IPC.
#[tokio::test]
async fn file_and_ipc_paths_agree_on_default_thickness_for_non_unit_size() {
    let dir = tempfile::tempdir().unwrap();
    let file_board = dir.path().join("file.kicad_pcb");
    let ipc_board = dir.path().join("ipc.kicad_pcb");
    std::fs::write(&file_board, KICAD_BOARD).unwrap();
    std::fs::write(&ipc_board, KICAD_BOARD).unwrap();

    let file_handler = make_handler(String::new()).await;
    let (is_error, file_body) = call_served(
        &file_handler,
        json!({
            "board": file_board.display().to_string(),
            "text": "BACK2",
            "x": 10.0,
            "y": 20.0,
            "size": 2.0
        }),
    )
    .await;
    assert!(!is_error, "{file_body}");
    assert_eq!(file_body["source"], "file");
    assert_eq!(file_body["thickness"], json!(0.3));

    let saved = std::fs::read_to_string(&file_board).unwrap();
    let tree = parse_sexp(&saved).unwrap();
    let written = tree
        .find_all("gr_text")
        .into_iter()
        .find(|n| n.get(1).and_then(|v| v.as_str()) == Some("BACK2"))
        .expect("BACK2 written");
    let file_thickness = written
        .find("effects")
        .and_then(|e| e.find("font"))
        .and_then(|f| f.find_f64("thickness"))
        .expect("thickness written");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let kicad = spawn_recording_board_text_kicad(&ipc_board, Arc::clone(&captured));
    let ipc_handler = make_handler(kicad.address().to_string()).await;
    let (is_error, ipc_body) = call_served(
        &ipc_handler,
        json!({
            "board": ipc_board.display().to_string(),
            "text": "IPCBACK2",
            "x": 10.0,
            "y": 20.0,
            "size": 2.0
        }),
    )
    .await;
    assert!(!is_error, "{ipc_body}");
    assert_eq!(ipc_body["source"], "ipc");
    assert_eq!(ipc_body["thickness"], json!(0.3));

    let sent = captured.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let attrs = sent[0].text.as_ref().unwrap().attributes.as_ref().unwrap();
    let ipc_thickness_mm = attrs.stroke_width.as_ref().unwrap().value_nm as f64 / 1_000_000.0;

    assert_eq!(file_thickness, 0.3);
    assert_eq!(ipc_thickness_mm, 0.3);
    assert_eq!(file_thickness, ipc_thickness_mm);
}

/// Issue #41: explicit thickness, mirror, bold and italic land identically
/// on both the file path and the IPC path.
#[tokio::test]
async fn explicit_thickness_mirror_bold_and_italic_work_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let file_board = dir.path().join("file.kicad_pcb");
    let ipc_board = dir.path().join("ipc.kicad_pcb");
    std::fs::write(&file_board, KICAD_BOARD).unwrap();
    std::fs::write(&ipc_board, KICAD_BOARD).unwrap();

    let file_handler = make_handler(String::new()).await;
    let (is_error, file_body) = call_served(
        &file_handler,
        json!({
            "board": file_board.display().to_string(),
            "text": "REV B",
            "x": 15.0,
            "y": 25.0,
            "layer": "B.SilkS",
            "size": 1.5,
            "thickness": 0.25,
            "mirror": true,
            "bold": true,
            "italic": true
        }),
    )
    .await;
    assert!(!is_error, "{file_body}");
    assert_eq!(file_body["thickness"], json!(0.25));
    assert_eq!(file_body["mirror"], json!(true));
    assert_eq!(file_body["bold"], json!(true));
    assert_eq!(file_body["italic"], json!(true));

    let saved = std::fs::read_to_string(&file_board).unwrap();
    let start = saved.find("(gr_text \"REV B\"").expect("REV B written");
    let (_, end) = copperpour_sexp::writer::find_balanced_block(&saved, start).unwrap();
    let block = &saved[start..end];
    assert!(block.contains("(size 1.5 1.5)"), "{block}");
    assert!(block.contains("(thickness 0.25)"), "{block}");
    assert!(block.contains("(bold yes)"), "{block}");
    assert!(block.contains("(italic yes)"), "{block}");
    assert!(block.contains("(justify mirror)"), "{block}");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let kicad = spawn_recording_board_text_kicad(&ipc_board, Arc::clone(&captured));
    let ipc_handler = make_handler(kicad.address().to_string()).await;
    let (is_error, ipc_body) = call_served(
        &ipc_handler,
        json!({
            "board": ipc_board.display().to_string(),
            "text": "REV B",
            "x": 15.0,
            "y": 25.0,
            "layer": "B.SilkS",
            "size": 1.5,
            "thickness": 0.25,
            "mirror": true,
            "bold": true,
            "italic": true
        }),
    )
    .await;
    assert!(!is_error, "{ipc_body}");
    assert_eq!(ipc_body["thickness"], json!(0.25));
    assert_eq!(ipc_body["mirror"], json!(true));
    assert_eq!(ipc_body["bold"], json!(true));
    assert_eq!(ipc_body["italic"], json!(true));

    let sent = captured.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let attrs = sent[0].text.as_ref().unwrap().attributes.as_ref().unwrap();
    assert_eq!(attrs.size.as_ref().unwrap().x_nm, 1_500_000);
    assert_eq!(attrs.size.as_ref().unwrap().y_nm, 1_500_000);
    assert_eq!(attrs.stroke_width.as_ref().unwrap().value_nm, 250_000);
    assert!(attrs.mirrored);
    assert!(attrs.bold);
    assert!(attrs.italic);
}

/// Invalid size, thickness, rotation, or style flags are refused before
/// touching either IPC or the saved board file.
#[tokio::test]
async fn invalid_style_and_dimension_arguments_are_refused_unwritten() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, KICAD_BOARD).unwrap();

    let captured = Arc::new(Mutex::new(Vec::new()));
    let kicad = spawn_recording_board_text_kicad(&board, Arc::clone(&captured));
    let ipc_handler = make_handler(kicad.address().to_string()).await;
    let file_handler = make_handler(String::new()).await;

    let bad_cases = [
        ("size", json!(0.0)),
        ("size", json!(-1.0)),
        ("size", json!(1e-7)),
        ("size", json!(1e-6)),
        ("size", json!(3000.0)),
        ("size", json!("big")),
        ("thickness", json!(0.0)),
        ("thickness", json!(-0.15)),
        ("thickness", json!(1e-7)),
        ("thickness", json!(3000.0)),
        ("thickness", json!("thick")),
        ("rotation", json!("90")),
        ("mirror", json!("yes")),
        ("bold", json!(1)),
        ("italic", json!("true")),
    ];
    for (field, value) in &bad_cases {
        let mut args = json!({
            "board": board.display().to_string(),
            "text": "BAD",
            "x": 10.0,
            "y": 10.0
        });
        args[*field] = value.clone();

        for (label, handler) in [("file", &file_handler), ("ipc", &ipc_handler)] {
            let (is_error, body) = call_served(handler, args.clone()).await;
            assert!(is_error, "{label} {field}={value}: {body}");
            assert_eq!(
                body["error"]["kind"],
                json!("invalid_argument"),
                "{label} {field}={value}: {body}"
            );
        }
        // Direct handler check too, bypassing JSON Schema validation.
        let direct =
            handle_add_board_text(&args, &mounting_hole_tests::ctx_with_ipc(String::new()))
                .await
                .unwrap();
        assert!(direct.is_error, "direct {field}={value}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&direct).as_deref(),
            Some("invalid_argument"),
            "direct {field}={value}"
        );
    }
    assert!(
        captured.lock().unwrap().is_empty(),
        "refused calls must never send CreateItems"
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        KICAD_BOARD,
        "refused calls must leave the board file untouched"
    );
}

/// Post-write readback rejects the old hardcoded `(thickness 0.15)` at
/// `size: 2.0`, as well as any dropped `mirror`, `bold` or `italic` flag.
#[test]
fn gr_text_landed_rejects_mismatched_effects() {
    let at = [10.0, 20.0, 0.0];
    let expected = GrTextEffects {
        size: 2.0,
        thickness: 0.3,
        mirror: true,
        bold: true,
        italic: true,
    };
    let valid = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                 (effects (font (size 2 2) (thickness 0.3) (bold yes) (italic yes)) (justify mirror)) \
                 (uuid \"u1\")))";
    assert_eq!(gr_text_landed(valid, "u1", at, expected), Ok(()));

    // The file-path bug from #41: hardcoded thickness 0.15 at size 2.0.
    let old_bug = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                   (effects (font (size 2 2) (thickness 0.15) (bold yes) (italic yes)) (justify mirror)) \
                   (uuid \"u1\")))";
    assert!(gr_text_landed(old_bug, "u1", at, expected).is_err());

    let missing_mirror = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                          (effects (font (size 2 2) (thickness 0.3) (bold yes) (italic yes))) \
                          (uuid \"u1\")))";
    assert!(gr_text_landed(missing_mirror, "u1", at, expected).is_err());

    let missing_bold = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                        (effects (font (size 2 2) (thickness 0.3) (italic yes)) (justify mirror)) \
                        (uuid \"u1\")))";
    assert!(gr_text_landed(missing_bold, "u1", at, expected).is_err());

    let missing_italic = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                          (effects (font (size 2 2) (thickness 0.3) (bold yes)) (justify mirror)) \
                          (uuid \"u1\")))";
    assert!(gr_text_landed(missing_italic, "u1", at, expected).is_err());

    // Unexpected mirror when mirror=false.
    let unmirrored = GrTextEffects {
        mirror: false,
        ..expected
    };
    assert!(gr_text_landed(valid, "u1", at, unmirrored).is_err());
}
