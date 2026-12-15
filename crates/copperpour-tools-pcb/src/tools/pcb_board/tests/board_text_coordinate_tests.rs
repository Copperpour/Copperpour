//! `add_board_text` writes the coordinates KiCad writes (#838).
use super::mounting_hole_tests::{blank_board, ctx_with_ipc};
use super::*;

/// KiCad's own serialization, from `specctra_two_resistors.README.md`.
const KICAD_BOARD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");

/// #838 through the served dispatch. The coordinates are the float noise
/// older responses reported (#747); KiCad 10.0.6 resaves them, and a
/// rotation of `90.00000000000001`, as `(at 54.61 27.94 90)` (see the
/// README). Nothing else in KiCad's file changes.
#[tokio::test]
async fn the_served_dispatch_writes_the_coordinates_kicad_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, KICAD_BOARD).unwrap();
    let handler = crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds");

    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 838,
            "method": "tools/call",
            "params": {
                "name": "add_board_text",
                "arguments": {
                    "board": path.display().to_string(),
                    "text": "hi",
                    "x": 54.60999999999999,
                    "y": 27.939999999999998,
                    "rotation": 90.00000000000001
                }
            }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_ne!(result["isError"], json!(true), "{result}");
    let body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["source"], json!("file"), "{body}");
    // The response echoes the caller's values, as #839 does.
    assert_eq!(body["x"], json!(54.60999999999999), "{body}");

    let after = std::fs::read_to_string(&path).unwrap();
    let start = after.find("(gr_text \"hi\"").expect("text written");
    let (_, end) = copperpour_sexp::writer::find_balanced_block(&after, start).unwrap();
    assert!(
        after[start..end].contains("(at 54.61 27.94 90)"),
        "{}",
        &after[start..end]
    );
    // KiCad saved this board in CRLF (the fixture is stored as written), and
    // the block goes in in CRLF too: a line break and an indent before it,
    // and no other kind of line break anywhere (#1513).
    let prefix = "\r\n  ";
    assert!(after[..start].ends_with(prefix), "{after:?}");
    assert!(
        !after.replace("\r\n", "").contains(['\n', '\r']),
        "a line break other than CRLF: {after:?}"
    );
    let rest = format!("{}{}", &after[..start - prefix.len()], &after[end..]);
    assert_eq!(rest, KICAD_BOARD, "KiCad's own content is unchanged");
}

/// `1.8e303` is finite, but rounding scales it past `f64::MAX`, and the
/// `inf` it becomes is not a number KiCad can load. Refused unwritten.
#[tokio::test]
async fn a_coordinate_rounding_cannot_represent_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();
    for field in ["x", "y", "rotation"] {
        let mut args = json!({
            "board": board.to_str().unwrap(),
            "text": "hi", "x": 5.0, "y": 5.0
        });
        args[field] = json!(1.8e303);
        let result = handle_add_board_text(&args, &ctx_with_ipc(String::new()))
            .await
            .unwrap();
        assert!(result.is_error, "{field}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument"),
            "{field}"
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before, "{field}");
    }
}

/// The readback against the file the bug wrote: the noisy `(at …)` is not
/// the position requested, and KiCad's resave of it is.
#[test]
fn gr_text_landed_reads_the_written_position() {
    let block = |at: &str| {
        format!(
            "(kicad_pcb (gr_text \"hi\" (at {at}) (layer \"F.SilkS\") \
             (effects (font (size 1 1) (thickness 0.15))) (uuid \"t1\")))"
        )
    };
    let at = [54.61, 27.94, 90.0];
    let effects = GrTextEffects {
        size: 1.0,
        thickness: 0.15,
        mirror: false,
        bold: false,
        italic: false,
    };
    let noisy = block("54.60999999999999 27.939999999999998 90.00000000000001");
    assert!(gr_text_landed(&noisy, "t1", at, effects).is_err());
    assert_eq!(
        gr_text_landed(&block("54.61 27.94 90"), "t1", at, effects),
        Ok(())
    );
    assert!(gr_text_landed(&block("54.61 27.94 90"), "t2", at, effects).is_err());
}
