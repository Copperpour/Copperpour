//! `import_svg_logo` places an SVG's viewport, not its raw path data (#147).
//!
//! The importer read each path's segments without the transform usvg resolves
//! for it, so a viewport in mm or pt shrank to its size in user units, and
//! group transforms and a viewBox origin were dropped. Each case runs through
//! served `tools/call` on a board KiCad 10 saved, once with no KiCad (the saved
//! `gr_poly`) and once against a KiCad double (the polygon `CreateItems` sends).

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
use crate::tools::ServerConfig;
use copperpour_ipc::gen::kiapi;
use copperpour_sexp::parser::parse_sexp;
use prost::Message;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// A 20 mm wide import at (40, 40). The first three are the same full-viewport
/// square in px, mm and pt; the last draws a half-size square 25 and 10 viewport
/// units in, through a group transform and a viewBox origin of (10, 10).
const CASES: [(&str, &str, [f64; 4]); 4] = [
    (
        "px",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 100 100"><path d="M0 0H100V100H0Z"/></svg>"#,
        [40.0, 40.0, 60.0, 60.0],
    ),
    (
        "mm",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20"><path d="M0 0H20V20H0Z"/></svg>"#,
        [40.0, 40.0, 60.0, 60.0],
    ),
    (
        "pt",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="20pt" height="20pt" viewBox="0 0 20 20"><path d="M0 0H20V20H0Z"/></svg>"#,
        [40.0, 40.0, 60.0, 60.0],
    ),
    (
        "group",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="10 10 100 100"><g transform="translate(35 20) scale(.5)"><path d="M0 0H100V100H0Z"/></g></svg>"#,
        [45.0, 42.0, 55.0, 52.0],
    ),
];

type Outlines = Arc<Mutex<Vec<Vec<(f64, f64)>>>>;

async fn import(case: &str, svg: &str, kicad: Option<Outlines>) -> (Vec<Vec<(f64, f64)>>, String) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"),
        &board,
    )
    .unwrap();
    let svg_path = dir.path().join(format!("{case}.svg"));
    std::fs::write(&svg_path, svg).unwrap();
    let double = kicad
        .clone()
        .map(|outlines| kicad_recording(&board, outlines));
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        // An endpoint nothing listens on: an empty address would read
        // `KICAD_API_SOCKET` and could reach a real KiCad.
        ipc_address: double.as_ref().map_or_else(
            || format!("ipc://{}", dir.path().join("no-kicad-here.sock").display()),
            |k| k.address().to_string(),
        ),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: false,
    })
    .await
    .expect("handler builds");
    let call = handler.handle_message(json!({
        "jsonrpc": "2.0", "id": 147, "method": "tools/call",
        "params": { "name": "import_svg_logo", "arguments": {
            "board": board, "svg": svg_path, "width_mm": 20.0, "x": 40.0, "y": 40.0
        } }
    }));
    let response = tokio::time::timeout(std::time::Duration::from_secs(60), call)
        .await
        .expect("tools/call answers within 60 s")
        .expect("tools/call receives a response");
    let result: CallToolResult =
        serde_json::from_value(response.result.expect("a result")).expect("an MCP result");
    assert!(!result.is_error, "{case}: {:?}", result.content);
    let source = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str::<serde_json::Value>(text).unwrap()["source"]
                .as_str()
                .unwrap()
                .to_string()
        }
        other => panic!("{case}: expected text content, got {other:?}"),
    };
    let outlines = match kicad {
        Some(outlines) => std::mem::take(&mut *outlines.lock().unwrap()),
        None => saved_outlines(&std::fs::read_to_string(&board).unwrap()),
    };
    (outlines, source)
}

/// Every `gr_poly` outline in a saved board, in mm.
fn saved_outlines(board: &str) -> Vec<Vec<(f64, f64)>> {
    parse_sexp(board)
        .unwrap()
        .find_all("gr_poly")
        .iter()
        .map(|poly| {
            poly.find("pts")
                .unwrap()
                .find_all("xy")
                .iter()
                .map(|xy| (xy.get_f64(1).unwrap(), xy.get_f64(2).unwrap()))
                .collect()
        })
        .collect()
}

/// A KiCad holding `board` that records the outlines of each polygon it is
/// asked to create, in mm, and acknowledges the request.
fn kicad_recording(
    board: &std::path::Path,
    outlines: Outlines,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board, move |command| {
        if !command.type_url.ends_with("CreateItems") {
            return None;
        }
        let request =
            kiapi::common::commands::CreateItems::decode(command.value.as_slice()).unwrap();
        for item in &request.items {
            let shape = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                .unwrap()
                .shape
                .unwrap();
            let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape.geometry
            else {
                panic!("expected a polygon, got {:?}", shape.geometry)
            };
            outlines
                .lock()
                .unwrap()
                .extend(set.polygons.into_iter().map(|polygon| {
                    polygon
                        .outline
                        .unwrap()
                        .nodes
                        .into_iter()
                        .map(|node| match node.geometry {
                            Some(kiapi::common::types::poly_line_node::Geometry::Point(p)) => (
                                copperpour_ipc::builders::nm_to_mm(p.x_nm),
                                copperpour_ipc::builders::nm_to_mm(p.y_nm),
                            ),
                            other => panic!("expected a point, got {other:?}"),
                        })
                        .collect()
                }));
        }
        Some(copperpour_ipc::builders::pack_any(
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
        ))
    })
}

/// The square `[xmin, ymin, xmax, ymax]`, in the order the path draws it.
fn assert_square(case: &str, outlines: &[Vec<(f64, f64)>], [x0, y0, x1, y1]: [f64; 4]) {
    assert_eq!(outlines.len(), 1, "{case}: {outlines:?}");
    let expected = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    assert_eq!(outlines[0].len(), expected.len(), "{case}: {outlines:?}");
    for (got, want) in outlines[0].iter().zip(expected) {
        assert!(
            (got.0 - want.0).abs() < 1e-4 && (got.1 - want.1).abs() < 1e-4,
            "{case}: got {outlines:?}, expected {expected:?}"
        );
    }
}

#[tokio::test]
async fn the_saved_polygon_places_the_svg_viewport() {
    for (case, svg, square) in CASES {
        let (outlines, source) = import(case, svg, None).await;
        assert_eq!(source, "file", "{case}");
        assert_square(case, &outlines, square);
    }
}

#[tokio::test]
async fn kicad_is_sent_the_same_polygon_as_the_file() {
    for (case, svg, square) in CASES {
        let (outlines, source) = import(case, svg, Some(Outlines::default())).await;
        assert_eq!(source, "ipc", "{case}");
        assert_square(case, &outlines, square);
    }
}
