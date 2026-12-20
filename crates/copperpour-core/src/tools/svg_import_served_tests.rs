//! `import_svg_logo` places an SVG's viewport, not its raw path data (#147).
//!
//! The importer read each path's segments without the transform usvg resolves
//! for it, so a viewport in mm or pt shrank to its size in user units, and
//! group transforms and a viewBox origin were dropped. Each case runs through
//! served `tools/call` on a board KiCad 10 saved, once with no KiCad (the saved
//! `gr_poly`) and once against a KiCad double (the polygon `CreateItems` sends).

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
use copperpour_ipc::proto::kiapi;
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

/// Every `BoardGraphicShape` item sent to `CreateItems`, represented as its
/// `PolySet` outlines in mm (each item should hold exactly one outline because
/// KiCad's `PCB_SHAPE` drops any outline after the first).
type RecordedShapes = Arc<Mutex<Vec<Vec<Vec<(f64, f64)>>>>>;

/// The 3-polygon SVG from #988 (warning triangle + base bar + lightning bolt).
const THREE_POLYGON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 88">
  <polygon points="50,3 97,85 87,85 50,20 13,85 3,85" fill="#000"/>
  <polygon points="3,85 97,85 92,76 8,76" fill="#000"/>
  <polygon points="52,29 38,56 49,56 45,73 63,48 51,48 58,29" fill="#000"/>
</svg>"##;

async fn call_import_svg_logo(
    board: &std::path::Path,
    svg_path: &std::path::Path,
    ipc_address: String,
    width_mm: f64,
    x: f64,
    y: f64,
) -> CallToolResult {
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address,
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
            "board": board, "svg": svg_path, "width_mm": width_mm, "x": x, "y": y
        } }
    }));
    let response = tokio::time::timeout(std::time::Duration::from_secs(60), call)
        .await
        .expect("tools/call answers within 60 s")
        .expect("tools/call receives a response");
    serde_json::from_value(response.result.expect("a result")).expect("an MCP result")
}

async fn import(
    case: &str,
    svg: &str,
    kicad: Option<RecordedShapes>,
) -> (Vec<Vec<(f64, f64)>>, String) {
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
    let double = kicad.clone().map(|shapes| kicad_recording(&board, shapes));
    let ipc_address = double.as_ref().map_or_else(
        || format!("ipc://{}", dir.path().join("no-kicad-here.sock").display()),
        |k| k.address().to_string(),
    );
    let result = call_import_svg_logo(&board, &svg_path, ipc_address, 20.0, 40.0, 40.0).await;
    assert!(!result.is_error, "{case}: {:?}", result.content);
    let (source, polygon_count) = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            let body = serde_json::from_str::<serde_json::Value>(text).unwrap();
            (
                body["source"].as_str().unwrap().to_string(),
                body["polygon_count"].as_u64().unwrap() as usize,
            )
        }
        other => panic!("{case}: expected text content, got {other:?}"),
    };
    let outlines = match kicad {
        Some(shapes) => {
            let recorded = std::mem::take(&mut *shapes.lock().unwrap());
            recorded
                .into_iter()
                .map(|mut polys| {
                    assert_eq!(
                        polys.len(),
                        1,
                        "{case}: each BoardGraphicShape must carry exactly one outline"
                    );
                    polys.remove(0)
                })
                .collect()
        }
        None => saved_outlines(&std::fs::read_to_string(&board).unwrap()),
    };
    assert_eq!(
        polygon_count,
        outlines.len(),
        "{case}: polygon_count mismatch"
    );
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

/// KiCad's answers to the commit bracket `run_commit` opens around the
/// `CreateItems` batch: a commit id for `BeginCommit`, an empty ack for
/// `EndCommit` (publish or drop). A double that records a drop reads the
/// `EndCommit` action itself before delegating here.
fn commit_answer(command: &prost_types::Any) -> Option<prost_types::Any> {
    if command.type_url.ends_with("BeginCommit") {
        return Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::BeginCommitResponse {
                id: Some(kiapi::common::types::Kiid {
                    value: "mock-commit".to_string(),
                }),
            },
            "kiapi.common.commands.BeginCommitResponse",
        ));
    }
    if command.type_url.ends_with("EndCommit") {
        return Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::EndCommitResponse {},
            "kiapi.common.commands.EndCommitResponse",
        ));
    }
    None
}

/// A KiCad holding `board` that records the `PolySet` outlines of each
/// `BoardGraphicShape` item it is asked to create, in mm, and acknowledges the
/// request.
fn kicad_recording(
    board: &std::path::Path,
    shapes: RecordedShapes,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board, move |command| {
        if let Some(answer) = commit_answer(command) {
            return Some(answer);
        }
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
            let item_outlines = set
                .polygons
                .into_iter()
                .map(|polygon| {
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
                })
                .collect();
            shapes.lock().unwrap().push(item_outlines);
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
        let (outlines, source) = import(case, svg, Some(RecordedShapes::default())).await;
        assert_eq!(source, "ipc", "{case}");
        assert_square(case, &outlines, square);
    }
}

/// #988: KiCad's `PCB_SHAPE` only keeps the first outline of a `PolySet`, so a
/// multi-polygon SVG must be sent as one `BoardGraphicShape` item per polygon,
/// matching the file fallback's one `gr_poly` per polygon.
#[tokio::test]
async fn multi_polygon_svg_sends_one_board_graphic_shape_per_polygon() {
    let cases = [
        ("three_polygons", THREE_POLYGON_SVG, 3usize),
        (
            "two_subpaths",
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
                <path d="M0 0 H40 V40 H0 Z M60 60 H100 V100 H60 Z" fill="#000"/>
            </svg>"##,
            2usize,
        ),
    ];

    for (case, svg, expected_count) in cases {
        let (file_outlines, file_source) = import(case, svg, None).await;
        assert_eq!(file_source, "file", "{case}");
        assert_eq!(file_outlines.len(), expected_count, "{case}");

        let shapes = RecordedShapes::default();
        let (ipc_outlines, ipc_source) = import(case, svg, Some(shapes)).await;
        assert_eq!(ipc_source, "ipc", "{case}");
        assert_eq!(ipc_outlines.len(), expected_count, "{case}");

        for (index, (got, want)) in ipc_outlines.iter().zip(&file_outlines).enumerate() {
            assert_eq!(got.len(), want.len(), "{case} polygon {index}");
            for (g, w) in got.iter().zip(want) {
                assert!(
                    (g.0 - w.0).abs() < 1e-4 && (g.1 - w.1).abs() < 1e-4,
                    "{case} polygon {index}: ipc {g:?} != file {w:?}"
                );
            }
        }
    }
}

/// #988: When KiCad rejects a subsequent polygon in the `CreateItems` batch,
/// `import_svg_logo` must return an error rather than claiming success, leave
/// the saved board file untouched, and drop the whole commit so the accepted
/// polygons do not stay on the live board.
#[tokio::test]
async fn multi_polygon_svg_partial_ipc_rejection_fails_without_touching_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"),
        &board,
    )
    .unwrap();
    let before = std::fs::read(&board).unwrap();
    let svg_path = dir.path().join("three_polygons.svg");
    std::fs::write(&svg_path, THREE_POLYGON_SVG).unwrap();

    let seen_items = Arc::new(Mutex::new(0usize));
    let seen_items_double = Arc::clone(&seen_items);
    let begun = Arc::new(Mutex::new(0usize));
    let begun_double = Arc::clone(&begun);
    let end_actions = Arc::new(Mutex::new(Vec::new()));
    let end_actions_double = Arc::clone(&end_actions);
    let double = spawn_kicad_holding_board(&board, move |command| {
        if command.type_url.ends_with("EndCommit") {
            let end = kiapi::common::commands::EndCommit::decode(command.value.as_slice()).unwrap();
            end_actions_double.lock().unwrap().push(end.action);
            return commit_answer(command);
        }
        if command.type_url.ends_with("BeginCommit") {
            *begun_double.lock().unwrap() += 1;
            return commit_answer(command);
        }
        if !command.type_url.ends_with("CreateItems") {
            return None;
        }
        let request =
            kiapi::common::commands::CreateItems::decode(command.value.as_slice()).unwrap();
        *seen_items_double.lock().unwrap() = request.items.len();
        let created_items = request
            .items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let (code, error_message, echoed) = if index == 1 {
                    (
                        kiapi::common::commands::ItemStatusCode::IscInvalidData as i32,
                        "invalid polygon".to_string(),
                        None,
                    )
                } else {
                    (
                        kiapi::common::commands::ItemStatusCode::IscOk as i32,
                        String::new(),
                        Some(item),
                    )
                };
                kiapi::common::commands::ItemCreationResult {
                    status: Some(kiapi::common::commands::ItemStatus {
                        code,
                        error_message,
                    }),
                    item: echoed,
                }
            })
            .collect();
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::CreateItemsResponse {
                header: None,
                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                created_items,
            },
            "kiapi.common.commands.CreateItemsResponse",
        ))
    });

    let result = call_import_svg_logo(
        &board,
        &svg_path,
        double.address().to_string(),
        6.0,
        98.0,
        122.4,
    )
    .await;
    assert_eq!(*seen_items.lock().unwrap(), 3);
    assert_eq!(
        *begun.lock().unwrap(),
        1,
        "the batch must run inside one commit"
    );
    assert_eq!(
        *end_actions.lock().unwrap(),
        vec![kiapi::common::commands::CommitAction::CmaDrop as i32],
        "a rejected polygon must drop the whole batch, not commit the accepted ones"
    );
    assert!(
        result.is_error,
        "partial CreateItems rejection must fail: {:?}",
        result.content
    );
    let payload = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    assert_eq!(payload["error"]["kind"], "handler_error");
    let reason = payload["error"]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("KiCad created 2 of 3 requested items")
            && reason.contains("invalid polygon")
            && reason.contains("changes dropped"),
        "unexpected error reason: {reason}"
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// #148's even-odd square with a centred opening, imported 20 mm wide at
/// (40, 40): 20 x 20 mm of ink around a 10 x 10 mm opening.
const HOLE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 100 100"><path fill-rule="evenodd" d="M0 0H100V100H0Z M25 25H75V75H25Z"/></svg>"#;

/// The area an outline encloses, by the shoelace formula, in mm².
fn enclosed_area(ring: &[(f64, f64)]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| ring[i].0 * ring[(i + 1) % n].1 - ring[(i + 1) % n].0 * ring[i].1)
        .sum::<f64>()
        .abs()
        / 2.0
}

/// #148: the opening stays open in the saved `gr_poly` and in the polygon
/// sent to KiCad, the same single outline on both paths.
#[tokio::test]
async fn a_compound_path_keeps_its_hole_in_the_file_and_over_ipc() {
    let (file, file_source) = import("hole", HOLE_SVG, None).await;
    let (ipc, ipc_source) = import("hole", HOLE_SVG, Some(RecordedShapes::default())).await;
    assert_eq!((file_source.as_str(), ipc_source.as_str()), ("file", "ipc"));
    assert_eq!(file.len(), 1, "{file:?}");
    assert!(
        (enclosed_area(&file[0]) - 300.0).abs() < 1e-6,
        "{file:?} encloses {} mm², expected 300",
        enclosed_area(&file[0])
    );
    assert_eq!(ipc.len(), file.len());
    assert_eq!(ipc[0].len(), file[0].len(), "ipc {ipc:?} != file {file:?}");
    for (g, w) in ipc[0].iter().zip(&file[0]) {
        assert!(
            (g.0 - w.0).abs() < 1e-4 && (g.1 - w.1).abs() < 1e-4,
            "ipc {ipc:?} != file {file:?}"
        );
    }
}

/// #148: a path whose painted area the import cannot keep is refused before
/// anything is written, to the file or to KiCad, as an expected refusal: two
/// overlapping even-odd squares, an unnamed bow tie, and a line, which
/// encloses no area and so paints nothing.
#[tokio::test]
async fn a_path_whose_fill_cannot_be_kept_is_refused_before_writing() {
    let cases = [
        (
            r#"<path id="overlap" fill-rule="evenodd" d="M0 0H60V60H0Z M40 40H100V100H40Z"/>"#,
            "SVG path 1 (id \"overlap\") has contours that cross, overlap or coincide, which \
             only a nonzero path whose contours all wind the same way can keep, so its filled \
             area cannot be imported; nothing was written.",
        ),
        (
            r#"<path d="M0 0H100V100H0Z"/><path d="M0 0L100 100H0L100 0Z"/>"#,
            "SVG path 2 has a contour that crosses itself, so its filled area cannot be \
             imported; nothing was written.",
        ),
        (
            r#"<path d="M0 0L100 100" stroke="black" fill="none"/>"#,
            "No fillable paths found in the SVG: only <path> elements that enclose an area are imported.",
        ),
    ];
    for (paths, reason) in cases {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"),
            &board,
        )
        .unwrap();
        let before = std::fs::read(&board).unwrap();
        let svg_path = dir.path().join("refused.svg");
        std::fs::write(
            &svg_path,
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">{paths}</svg>"#
            ),
        )
        .unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "import_svg_logo",
            json!({ "board": board, "svg": svg_path, "width_mm": 20.0 }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(captured, 0, "expected refusal adds no report: {body}");
        assert_eq!(
            body["error"],
            json!({ "kind": "invalid_argument", "field": "svg", "reason": reason }),
            "{body}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before);

        let shapes = RecordedShapes::default();
        let double = kicad_recording(&board, shapes.clone());
        let result = call_import_svg_logo(
            &board,
            &svg_path,
            double.address().to_string(),
            20.0,
            0.0,
            0.0,
        )
        .await;
        assert!(result.is_error, "{:?}", result.content);
        assert!(shapes.lock().unwrap().is_empty(), "KiCad was sent items");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }
}
