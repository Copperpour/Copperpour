//! Full MCP-tool regression against a running KiCad PCB Editor.
//!
//! The workflow opens a disposable board under Xvfb and supplies its socket.
//! This test intentionally crosses every layer: JSON-RPC stdio, tool routing,
//! platform footprint-library discovery, `.kicad_mod` preparation, and live IPC.

use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::{SexpNode, parse_sexp};
use prost::Message;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

#[path = "../../test-support/isolated_copperpour_home.rs"]
mod isolated_copperpour_home;
use isolated_copperpour_home::isolate_copperpour_home;

/// `COPPERPOUR_<name>`.
fn test_env(name: &str) -> Option<String> {
    copperpour_core::app_dirs::env_var(name).and_then(|value| value.into_string().ok())
}

struct McpProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    _state_dir: tempfile::TempDir,
}

impl McpProcess {
    fn spawn(socket: &str) -> Self {
        let config = tempfile::Builder::new().suffix(".json").tempfile().unwrap();
        let kicad_cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        std::fs::write(
            config.path(),
            serde_json::to_vec(&json!({"ipc_address": socket, "kicad_cli": kicad_cli})).unwrap(),
        )
        .unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let (_, config_path) = config.keep().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_copperpour"));
        isolate_copperpour_home(&mut command, state_dir.path());
        let mut child = command
            .arg("--config")
            .arg(config_path)
            .env("COPPERPOUR_STATE_DIR", state_dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("failed to start Copperpour MCP server");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut process = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            _state_dir: state_dir,
        };
        process.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "live-kicad-tools", "version": "0"}
            }),
        );
        process
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        // scripts/live-ipc-tests.sh credits the commands logged after this to the tool.
        if let Some(tool) = params["name"].as_str() {
            eprintln!("tool: {tool}");
        }
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "Copperpour exited before replying"
            );
            let response: Value = serde_json::from_str(line.trim()).unwrap();
            if response["id"] == id {
                return response;
            }
        }
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let response = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &response["result"];
        assert_ne!(
            result["isError"], true,
            "tool {name} failed: {}",
            result["content"][0]["text"]
        );
        result.clone()
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Send KiCad a command Copperpour itself never sends, and return its answer.
fn kicad_command(
    socket: &str,
    command: &impl Message,
    type_name: &str,
) -> kiapi::common::ApiResponse {
    use nng::options::Options;

    let request = kiapi::common::ApiRequest {
        header: Some(kiapi::common::ApiRequestHeader {
            client_name: "copperpour-live-test".into(),
            ..Default::default()
        }),
        message: Some(copperpour_ipc::builders::pack_any(command, type_name)),
    };
    let raw = nng::Socket::new(nng::Protocol::Req0).unwrap();
    let limit = Some(Duration::from_secs(60));
    raw.set_opt::<nng::options::SendTimeout>(limit).unwrap();
    raw.set_opt::<nng::options::RecvTimeout>(limit).unwrap();
    // One request: NNG would otherwise send it again after its resend time.
    raw.set_opt::<nng::options::protocol::reqrep::ResendTime>(None)
        .unwrap();
    raw.dial(socket).unwrap();
    raw.send(nng::Message::from(request.encode_to_vec().as_slice()))
        .unwrap();
    let reply = kiapi::common::ApiResponse::decode(raw.recv().unwrap().as_slice()).unwrap();
    assert_eq!(
        reply.status.as_ref().unwrap().status,
        kiapi::common::ApiStatusCode::AsOk as i32,
        "{reply:?}"
    );
    reply
}

fn footprint<'a>(tree: &'a SexpNode, reference: &str) -> &'a SexpNode {
    tree.find_all("footprint")
        .into_iter()
        .find(|node| {
            node.find_all("property").into_iter().any(|property| {
                property.get(1).and_then(SexpNode::as_str) == Some("Reference")
                    && property.get(2).and_then(SexpNode::as_str) == Some(reference)
            })
        })
        .unwrap_or_else(|| panic!("placed footprint {reference} is missing from saved board"))
}

fn live_footprint(
    ipc: &KiCadIpcClient,
    board: &std::path::Path,
    reference: &str,
) -> kiapi::board::types::FootprintInstance {
    let document = ipc.find_open_board(board).unwrap();
    ipc.get_items_in(
        document,
        kiapi::common::types::KiCadObjectType::KotPcbFootprint,
    )
    .unwrap()
    .into_iter()
    .filter_map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok())
    .find(|footprint| {
        footprint
            .reference_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.as_str())
            == Some(reference)
    })
    .unwrap_or_else(|| panic!("live footprint {reference} is missing"))
}

fn footprint_pad_size(
    footprint: &kiapi::board::types::FootprintInstance,
    number: &str,
) -> (i64, i64) {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .filter_map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).ok())
        .find(|pad| pad.number == number)
        .and_then(|pad| pad.pad_stack)
        .and_then(|stack| stack.copper_layers.into_iter().next())
        .and_then(|layer| layer.size)
        .map(|size| (size.x_nm, size.y_nm))
        .unwrap_or_else(|| panic!("pad {number} is missing its copper size"))
}

fn footprint_models(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Vec<kiapi::board::types::Footprint3DModel> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| {
            item.type_url
                .ends_with("kiapi.board.types.Footprint3DModel")
        })
        .map(|item| kiapi::board::types::Footprint3DModel::decode(item.value.as_slice()).unwrap())
        .collect()
}

fn footprint_text_stroke_widths(footprint: &kiapi::board::types::FootprintInstance) -> Vec<i64> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.BoardText"))
        .map(|item| kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap())
        .filter_map(|text| {
            text.text
                .and_then(|text| text.attributes)
                .and_then(|attributes| attributes.stroke_width)
                .map(|width| width.value_nm)
        })
        .collect()
}

#[test]
#[ignore = "requires a running KiCad GUI, API socket, and standard footprint libraries"]
fn place_component_loads_real_library_geometry() {
    let board = test_env("LIVE_KICAD_BOARD")
        .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board");
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let lib_id =
        test_env("LIVE_KICAD_FOOTPRINT").unwrap_or_else(|| "Resistor_SMD:R_0402_1005Metric".into());
    let reference = test_env("LIVE_KICAD_PLACE_REFERENCE").unwrap_or_else(|| "R900".into());

    let ipc = KiCadIpcClient::new(&socket);
    let ready = (0..100).any(|_| {
        if ipc.ping().unwrap_or(false) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
        false
    });
    assert!(ready, "KiCad IPC socket never became ready");

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_components"}));
    let placed = mcp.tool(
        "place_component",
        json!({
            "board": board,
            "footprint": lib_id,
            "reference": reference,
            "x": 42.0,
            "y": 37.0,
            "rotation": 90.0,
            "layer": "F.Cu"
        }),
    );
    let body: Value = serde_json::from_str(placed["content"][0]["text"].as_str().unwrap())
        .expect("place_component did not return JSON");
    assert_eq!(body["placed"], reference);
    assert_eq!(body["footprint"], lib_id);

    let wrong_board = std::path::Path::new(&board)
        .with_file_name("not-the-active-board.kicad_pcb")
        .to_string_lossy()
        .into_owned();
    let rejected = mcp.request(
        "tools/call",
        json!({
            "name": "move_component",
            "arguments": {
                "board": wrong_board,
                "reference": reference,
                "x": 99.0,
                "y": 99.0
            }
        }),
    );
    assert_eq!(
        rejected["result"]["isError"], true,
        "wrong-board mutation was not rejected: {rejected}"
    );

    let edited = mcp.tool(
        "edit_component",
        json!({"board": board, "reference": reference, "value": "10k"}),
    );
    let edited: Value = serde_json::from_str(edited["content"][0]["text"].as_str().unwrap())
        .expect("edit_component did not return JSON");
    assert_eq!(edited["value"], "10k");
    // A reference that names no footprint is the caller's mistake (#2022).
    for absent in ["", "R899"] {
        let refused = mcp.request(
            "tools/call",
            json!({
                "name": "edit_component",
                "arguments": { "board": board, "reference": absent, "value": "1k" }
            }),
        );
        let text = refused["result"]["content"][0]["text"].as_str().unwrap();
        let refused: Value = serde_json::from_str(text).unwrap();
        assert_eq!(refused["error"]["kind"], "invalid_argument", "{refused}");
        assert_eq!(refused["error"]["field"], "reference", "{refused}");
    }

    let array = mcp.tool(
        "place_component_array",
        json!({
            "board": board,
            "footprint": lib_id,
            "start_x": 30.0,
            "start_y": 50.0,
            "count_x": 2,
            "count_y": 1,
            "spacing_x": 5.0,
            "ref_prefix": "R",
            "ref_start": 910
        }),
    );
    let array: Value = serde_json::from_str(array["content"][0]["text"].as_str().unwrap())
        .expect("place_component_array did not return JSON");
    assert_eq!(array["placed_count"], 2);

    let aligned = mcp.tool(
        "align_components",
        json!({
            "board": board,
            "references": ["R910", "R911"],
            "axis": "y",
            "value": 55.0
        }),
    );
    let aligned: Value = serde_json::from_str(aligned["content"][0]["text"].as_str().unwrap())
        .expect("align_components did not return JSON");
    assert_eq!(aligned["aligned_count"], 2);

    KiCadIpcClient::new(&socket)
        .save_board()
        .expect("failed to save board after placement");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let placed = footprint(&tree, &reference);
    assert!(
        placed.find_all("pad").len() >= 2,
        "placed library footprint lost its pads"
    );
    assert!(placed.find_all("property").into_iter().any(|property| {
        property.get(1).and_then(SexpNode::as_str) == Some("Value")
            && property.get(2).and_then(SexpNode::as_str) == Some("10k")
    }));
    let at = placed
        .find("at")
        .expect("placed footprint has no board position");
    assert!((at.get_f64(1).unwrap() - 42.0).abs() < 1e-6);
    assert!((at.get_f64(2).unwrap() - 37.0).abs() < 1e-6);
    assert!((at.get_f64(3).unwrap() - 90.0).abs() < 1e-6);

    for array_reference in ["R910", "R911"] {
        let array_footprint = footprint(&tree, array_reference);
        let at = array_footprint
            .find("at")
            .expect("array footprint has no board position");
        assert!((at.get_f64(2).unwrap() - 55.0).abs() < 1e-6);
    }
}

/// Issue #462 through the public MCP boundary and a real KiCad PCB Editor.
///
/// This proves more than a successful tool response: the tool must select IPC,
/// KiCad must expose the new footprint through live readback, and a KiCad save
/// must persist the exact shipped library id and NPTH drill geometry.
#[test]
#[ignore = "requires a running KiCad GUI, API socket, disposable open board, and standard footprint libraries"]
fn add_mounting_hole_round_trips_through_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let reference = test_env("LIVE_KICAD_HOLE_REFERENCE").unwrap_or_else(|| "H900".to_string());
    let expected_lib_id = "MountingHole:MountingHole_3.2mm_M3";

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_board"}));
    let result = mcp.tool(
        "add_mounting_hole",
        json!({
            "board": board,
            "x": 42.0,
            "y": 37.0,
            "drill_diameter": 3.2,
            "reference": reference
        }),
    );
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
        .expect("add_mounting_hole did not return JSON");
    assert_eq!(body["source"], "ipc", "{body}");
    assert_eq!(body["reference"], reference, "{body}");
    assert_eq!(body["footprint"], expected_lib_id, "{body}");

    let live = live_footprint(&ipc, &board, &reference);
    assert_eq!(
        live.definition
            .as_ref()
            .and_then(|definition| definition.id.as_ref())
            .map(|id| format!("{}:{}", id.library_nickname, id.entry_name)),
        Some(expected_lib_id.to_string()),
        "live KiCad readback did not preserve the shipped library identity"
    );

    ipc.save_board().expect("failed to save live board");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let saved = footprint(&tree, &reference);
    assert_eq!(
        saved.get(1).and_then(SexpNode::as_str),
        Some(expected_lib_id)
    );
    let pad = saved
        .find_all("pad")
        .into_iter()
        .next()
        .expect("saved mounting hole has no pad");
    assert_eq!(pad.get(2).and_then(SexpNode::as_str), Some("np_thru_hole"));
    assert!((pad.find("drill").unwrap().get_f64(1).unwrap() - 3.2).abs() < 1e-6);
}

/// The area a closed outline encloses, in mm², by the shoelace formula, and
/// its bounding box `[xmin, ymin, xmax, ymax]`.
fn area_and_bounds(ring: &[(f64, f64)]) -> (f64, [f64; 4]) {
    let n = ring.len();
    let area = (0..n)
        .map(|i| ring[i].0 * ring[(i + 1) % n].1 - ring[(i + 1) % n].0 * ring[i].1)
        .sum::<f64>()
        .abs()
        / 2.0;
    let bounds = ring.iter().fold(
        [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
        |[x0, y0, x1, y1], &(x, y)| [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
    );
    (area, bounds)
}

/// The two filled polygons a 20 mm import at (40, 40) of a square with a
/// 12 mm hole and a 4 mm island in it must give: the frame, its outline
/// passing through the hole's corners, and the island.
fn assert_frame_and_island(source: &str, mut polygons: Vec<Vec<(f64, f64)>>) {
    assert_eq!(polygons.len(), 2, "{source}: {polygons:?}");
    polygons.sort_by(|a, b| area_and_bounds(a).0.total_cmp(&area_and_bounds(b).0));
    let expected = [
        (16.0, [48.0, 48.0, 52.0, 52.0]),
        (400.0 - 144.0, [40.0, 40.0, 60.0, 60.0]),
    ];
    for (polygon, (area, bounds)) in polygons.iter().zip(expected) {
        let (got_area, got_bounds) = area_and_bounds(polygon);
        assert!(
            (got_area - area).abs() < 1e-3
                && got_bounds
                    .iter()
                    .zip(bounds)
                    .all(|(g, w)| (g - w).abs() < 1e-4),
            "{source}: {polygon:?} has area {got_area} and bounds {got_bounds:?}, \
             expected {area} and {bounds:?}"
        );
    }
    for corner in [(44.0, 44.0), (56.0, 44.0), (56.0, 56.0), (44.0, 56.0)] {
        assert!(
            polygons[1]
                .iter()
                .any(|p| (p.0 - corner.0).abs() < 1e-4 && (p.1 - corner.1).abs() < 1e-4),
            "{source}: the frame's outline misses the hole corner {corner:?}: {:?}",
            polygons[1]
        );
    }
}

/// #148: a compound path's hole, and the island inside it, survive a live
/// import and KiCad's save. Every polygon KiCad holds on the layer, and every
/// `gr_poly` it saves there, is a filled single outline with the hole cut in.
#[test]
#[ignore = "requires a running KiCad GUI, API socket, and disposable open board"]
fn import_svg_logo_keeps_holes_through_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let document = loop {
        match ipc.find_open_board(&board) {
            Ok(document) => break document,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let svg = tempfile::Builder::new().suffix(".svg").tempfile().unwrap();
    std::fs::write(
        svg.path(),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 100 100"><path fill-rule="evenodd" d="M0 0H100V100H0Z M20 20H80V80H20Z M40 40H60V60H40Z"/></svg>"#,
    )
    .unwrap();

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_board"}));
    let body = tool_body(&mcp.tool(
        "import_svg_logo",
        json!({"board": board, "svg": svg.path(), "width_mm": 20.0, "x": 40.0, "y": 40.0, "layer": "B.SilkS"}),
    ));
    assert_eq!(body["source"], "ipc", "{body}");
    assert_eq!(body["polygon_count"], 2, "{body}");

    let live: Vec<Vec<(f64, f64)>> = ipc
        .get_items_in(document, kiapi::common::types::KiCadObjectType::KotPcbShape)
        .unwrap()
        .into_iter()
        .map(|item| kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap())
        .filter(|shape| shape.layer == kiapi::board::types::BoardLayer::BlBSilkS as i32)
        .map(|shape| {
            let shape = shape.shape.unwrap();
            assert_eq!(
                shape.attributes.and_then(|a| a.fill).map(|f| f.fill_type),
                Some(kiapi::common::types::GraphicFillType::GftFilled as i32)
            );
            let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape.geometry
            else {
                panic!("expected only the imported polygons on B.SilkS")
            };
            assert_eq!(set.polygons.len(), 1, "one outline per item: {set:?}");
            let polygon = &set.polygons[0];
            assert!(polygon.holes.is_empty(), "{polygon:?}");
            polygon
                .outline
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .map(|node| match &node.geometry {
                    Some(kiapi::common::types::poly_line_node::Geometry::Point(p)) => (
                        copperpour_ipc::builders::nm_to_mm(p.x_nm),
                        copperpour_ipc::builders::nm_to_mm(p.y_nm),
                    ),
                    other => panic!("expected a point, got {other:?}"),
                })
                .collect()
        })
        .collect();
    assert_frame_and_island("live", live);

    ipc.save_board().expect("failed to save live board");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let saved: Vec<Vec<(f64, f64)>> = tree
        .find_all("gr_poly")
        .into_iter()
        .filter(|poly| poly.find("layer").and_then(|l| l.get(1)?.as_str()) == Some("B.SilkS"))
        .map(|poly| {
            let fill = poly.find("fill").and_then(|f| f.get(1)?.as_str());
            assert!(matches!(fill, Some("yes" | "solid")), "unfilled: {fill:?}");
            poly.find("pts")
                .unwrap()
                .find_all("xy")
                .iter()
                .map(|xy| (xy.get_f64(1).unwrap(), xy.get_f64(2).unwrap()))
                .collect()
        })
        .collect();
    assert_frame_and_island("saved", saved);
}

#[test]
#[ignore = "requires a running KiCad GUI, API socket, saved schematic, and matching open board"]
fn schematic_sync_apply_then_dry_run_is_noop() {
    let board = test_env("LIVE_KICAD_BOARD")
        .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board");
    let schematic = test_env("LIVE_KICAD_SCHEMATIC")
        .expect("COPPERPOUR_LIVE_KICAD_SCHEMATIC must name the saved, closed root schematic");
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "sch_export"}));

    let dry_run = mcp.tool(
        "update_pcb_from_schematic",
        json!({"schematic": schematic, "board": board, "dry_run": true}),
    );
    let dry_run: Value =
        serde_json::from_str(dry_run["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        dry_run["status"], "ready",
        "fixture must require a sync: {dry_run}"
    );
    let revision = dry_run["plan_revision"]
        .as_str()
        .expect("dry run returned no plan revision");

    let applied = mcp.tool(
        "update_pcb_from_schematic",
        json!({
            "schematic": schematic,
            "board": board,
            "dry_run": false,
            "expected_plan_revision": revision
        }),
    );
    let applied: Value =
        serde_json::from_str(applied["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(applied["outcome"]["status"], "complete");
    assert_eq!(
        applied["outcome"]["source"],
        "saved_schematic_hierarchy_and_live_editor"
    );

    let after = mcp.tool(
        "update_pcb_from_schematic",
        json!({"schematic": schematic, "board": board, "dry_run": true}),
    );
    let after: Value = serde_json::from_str(after["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(after["status"], "noop", "apply did not converge: {after}");
}

/// Each track's, arc's and via's net by KIID, and each footprint pad's by
/// `<reference>.<number>`, as a saved board holds them.
fn saved_nets(text: &str) -> std::collections::BTreeMap<String, String> {
    let tree = parse_sexp(text).unwrap();
    let net = |node: &SexpNode| {
        node.find("net")
            .and_then(|net| net.get(1))
            .and_then(SexpNode::as_str)
            .unwrap_or("")
            .to_string()
    };
    let mut nets = std::collections::BTreeMap::new();
    for item in ["segment", "arc", "via"]
        .into_iter()
        .flat_map(|kind| tree.find_all(kind))
    {
        let kiid = item.find("uuid").and_then(|uuid| uuid.get(1)).unwrap();
        nets.insert(kiid.as_str().unwrap().to_string(), net(item));
    }
    for footprint in tree.find_all("footprint") {
        let reference = footprint
            .find_all("property")
            .into_iter()
            .find(|property| property.get(1).and_then(SexpNode::as_str) == Some("Reference"))
            .and_then(|property| property.get(2))
            .and_then(SexpNode::as_str)
            .unwrap();
        for pad in footprint.find_all("pad") {
            let number = pad.get(1).and_then(SexpNode::as_str).unwrap();
            nets.insert(format!("{reference}.{number}"), net(pad));
        }
    }
    nets
}

/// #1249: on this project (`pcb_sync_unused_net_kicad10/README.md`), KiCad
/// 10.0.8's Update PCB from Schematic removed `/A5`, R1's old net, and left
/// the B.Cu track on it, which the pad does not connect, on no net; R2's and
/// R3's tracks went to `/B6` with their pads. After the sync's acknowledged
/// apply and a save, every pad and track is on the net KiCad's own saved
/// board has.
#[test]
#[ignore = "requires a running KiCad GUI and the disposable open board"]
fn schematic_sync_leaves_copper_where_kicad_update_pcb_leaves_it() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let schematic = board.with_file_name("t1224b.kicad_sch");
    std::fs::write(
        &schematic,
        include_bytes!(
            "../../copperpour-core/tests/fixtures/pcb_sync_unused_net_kicad10/t1224b.kicad_sch"
        ),
    )
    .unwrap();
    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "sch_export"}));
    let mut sync = |arguments: Value| {
        let response = mcp.request(
            "tools/call",
            json!({"name": "update_pcb_from_schematic", "arguments": arguments}),
        );
        tool_body(&response["result"])
    };
    let mut arguments = json!({"schematic": schematic, "board": board, "dry_run": true});

    let refused = sync(arguments.clone());
    assert_eq!(refused["status"], "conflict", "{refused:#}");
    let acknowledged = refused["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|note| note["code"] == "routed_pad_net_change")
        .map(|note| {
            let mut change = note["net_change"].clone();
            change["reference"] = note["reference"].clone();
            change
        })
        .collect::<Vec<_>>();
    assert_eq!(acknowledged.len(), 3, "{refused:#}");
    arguments["acknowledged_net_changes"] = json!(acknowledged);
    let plan = sync(arguments.clone());
    assert_eq!(plan["status"], "ready", "{plan:#}");
    assert_eq!(
        plan["copper_net_changes"],
        json!([{
            "kind": "track",
            "kiid": "5570c215-cfab-4402-8c4f-c9532dd342d1",
            "from": "/A5",
            "to": ""
        }]),
        "{plan:#}"
    );
    arguments["dry_run"] = json!(false);
    arguments["expected_plan_revision"] = plan["plan_revision"].clone();
    let applied = sync(arguments);
    assert_eq!(applied["status"], "applied", "{applied:#}");
    assert_eq!(
        applied["coverage"]["copper_net_changes"],
        json!({"planned": 1, "applied": 1}),
        "{applied:#}"
    );
    ipc.save_board().unwrap();
    let saved = saved_nets(&std::fs::read_to_string(&board).unwrap());
    let updated = saved_nets(include_str!(
        "../../copperpour-core/tests/fixtures/pcb_sync_unused_net_kicad10/t1224b.updated.kicad_pcb"
    ));
    assert_eq!(saved, updated);
    assert_eq!(updated["5570c215-cfab-4402-8c4f-c9532dd342d1"], "");
}

/// #1199: a board drawn next to KiCad's coordinate limit leaves no room to
/// stage an addition, so the sync refuses its plan as `plan_blocked` in the
/// dry run and the apply, and KiCad's footprints stay as they were. The
/// schematic is KiCad 10's `batch_connect_kicad10.kicad_sch`, whose U1 and
/// U2 use the stock `Package_DIP:DIP-8_W7.62mm`.
#[test]
#[ignore = "requires a running KiCad GUI and a disposable open board"]
fn schematic_sync_refuses_staging_past_the_coordinate_limit() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let schematic = board.with_file_name("coordinate_limit.kicad_sch");
    std::fs::write(
        &schematic,
        include_bytes!("../../copperpour-core/tests/fixtures/batch_connect_kicad10.kicad_sch"),
    )
    .unwrap();

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let document = loop {
        match ipc.find_open_board(&board) {
            Ok(document) => break document,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_text", "sch_export"] {
        mcp.tool("load_toolset", json!({"name": toolset}));
    }
    // The board's measured extent now ends past x = 2140 mm, so the first
    // staged part would reach past 2147.48 mm.
    let added = tool_body(&mcp.tool(
        "add_board_text",
        json!({"board": board, "text": "edge", "x": 2140.0, "y": 50.0, "layer": "F.Fab", "size": 1.5}),
    ));
    assert_eq!(added["source"], "ipc", "{added}");
    let footprints = |ipc: &KiCadIpcClient| {
        ipc.get_items_in(
            document.clone(),
            kiapi::common::types::KiCadObjectType::KotPcbFootprint,
        )
        .unwrap()
        .into_iter()
        .map(|item| item.value)
        .collect::<Vec<_>>()
    };
    let before = footprints(&ipc);

    let sync = |mcp: &mut McpProcess, arguments: Value| {
        let response = mcp.request(
            "tools/call",
            json!({"name": "update_pcb_from_schematic", "arguments": arguments}),
        );
        let result = &response["result"];
        assert_eq!(result["isError"], true, "{result}");
        tool_body(result)
    };
    let planned = sync(
        &mut mcp,
        json!({"schematic": schematic, "board": board, "dry_run": true}),
    );
    let applied = sync(
        &mut mcp,
        json!({
            "schematic": schematic,
            "board": board,
            "dry_run": false,
            "expected_plan_revision": planned["plan_revision"]
        }),
    );

    for body in [&planned, &applied] {
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["status"], "conflict", "{body}");
        let refused = body["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|note| note["code"] == "staging_out_of_range")
            .count();
        assert_eq!(refused, 2, "U1 and U2: {body}");
    }
    assert_eq!(footprints(&ipc), before);
}

#[test]
#[ignore = "requires a running KiCad GUI and a disposable open board"]
fn footprint_library_update_apply_then_dry_run_is_noop() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let project = board.with_extension("kicad_pro");
    assert!(
        project.is_file(),
        "the disposable board needs a sibling .kicad_pro"
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let project_dir = board.parent().unwrap();
    let library_dir = project_dir.join("copperpour-update-fixture.pretty");
    let footprint_path = library_dir.join("RefreshFixture.kicad_mod");
    let reference = "REFRESH900";
    let library_id = "copperpour-update-fixture:RefreshFixture";

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool(
        "load_toolset",
        json!({"name": ["library", "footprint_editing", "pcb_components"]}),
    );
    mcp.tool(
        "create_footprint",
        json!({
            "output": footprint_path,
            "name": "RefreshFixture",
            "description": "revision A",
            "fab_reference": false,
            "pads": [
                {
                    "number": "1",
                    "type": "smd",
                    "shape": "rect",
                    "x": -1.0,
                    "y": 0.0,
                    "width": 1.0,
                    "height": 1.0
                },
                {
                    "number": "2",
                    "type": "smd",
                    "shape": "rect",
                    "x": 1.0,
                    "y": 0.0,
                    "width": 1.0,
                    "height": 1.0
                }
            ],
            "body_width": 3.0,
            "body_height": 2.0,
            "model": {
                "path": "../models/revision-a.step",
                "offset": {"x": 0.0, "y": 0.0, "z": 0.0},
                "scale": {"x": 1.0, "y": 1.0, "z": 1.0},
                "rotate": {"x": 0.0, "y": 0.0, "z": 0.0}
            }
        }),
    );
    let mut footprint_source = std::fs::read_to_string(&footprint_path).unwrap();
    let root_end = footprint_source
        .rfind("\n)")
        .expect("created footprint must have a closing root");
    footprint_source.insert_str(
        root_end,
        r#"
  (fp_text user "${REFERENCE}" (at 0 1.5 0) (layer "F.Fab")
    (uuid "f96c2efe-5925-4f74-81d2-f89a56f57e13")
    (effects (font (size 0.8 0.8) (thickness 0.11))))"#,
    );
    std::fs::write(&footprint_path, footprint_source).unwrap();
    mcp.tool(
        "register_footprint_library",
        json!({
            "library_path": library_dir,
            "nickname": "copperpour-update-fixture",
            "scope": "project",
            "project": project
        }),
    );
    mcp.tool(
        "place_component",
        json!({
            "board": board,
            "footprint": library_id,
            "reference": reference,
            "x": 42.0,
            "y": 37.0,
            "rotation": 37.0,
            "layer": "F.Cu"
        }),
    );

    let before = live_footprint(&ipc, &board, reference);
    let before_id = before.id.clone();
    let before_position = before.position;
    let before_orientation = before.orientation;
    let before_layer = before.layer;
    let before_pad_one = footprint_pad_size(&before, "1");
    let before_models = footprint_models(&before);

    mcp.tool(
        "edit_footprint_pad",
        json!({
            "footprint_path": footprint_path,
            "pad_number": "1",
            "width": 2.0,
            "height": 1.5
        }),
    );
    mcp.tool(
        "set_footprint_graphics",
        json!({
            "footprint_path": footprint_path,
            "selector": {"layer": "F.CrtYd"},
            "mode": "replace",
            "graphics": [{
                "type": "rect",
                "start": {"x": -2.5, "y": -1.5},
                "end": {"x": 2.5, "y": 1.5},
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]
        }),
    );
    mcp.tool(
        "set_footprint_metadata",
        json!({
            "footprint_path": footprint_path,
            "description": "revision B",
            "tags": ["copperpour", "refresh"]
        }),
    );
    mcp.tool(
        "set_footprint_models",
        json!({
            "footprint_path": footprint_path,
            "mode": "replace",
            "models": [{
                "path": "../models/revision-b.step",
                "offset": {"x": 1.0, "y": 2.0, "z": 3.0},
                "scale": {"x": 1.0, "y": 1.0, "z": 1.0},
                "rotate": {"x": 90.0, "y": 0.0, "z": 45.0}
            }]
        }),
    );

    let dry_run = mcp.tool(
        "update_footprints_from_library",
        json!({
            "board": board,
            "references": [reference],
            "dry_run": true
        }),
    );
    let dry_run: Value =
        serde_json::from_str(dry_run["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(dry_run["status"], "ready", "{dry_run}");
    assert_eq!(dry_run["coverage"]["selected"]["planned"], 1);
    assert_eq!(dry_run["coverage"]["changed"]["planned"], 1);
    let revision = dry_run["plan_revision"].as_str().unwrap();

    let applied = mcp.tool(
        "update_footprints_from_library",
        json!({
            "board": board,
            "references": [reference],
            "dry_run": false,
            "expected_plan_revision": revision
        }),
    );
    let applied: Value =
        serde_json::from_str(applied["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(applied["outcome"]["status"], "complete");
    assert_eq!(applied["outcome"]["source"], "live_editor");
    assert_eq!(applied["outcome"]["completed"], 1);

    let after = live_footprint(&ipc, &board, reference);
    assert_eq!(after.id, before_id);
    assert_eq!(after.position, before_position);
    assert_eq!(after.orientation, before_orientation);
    assert_eq!(after.layer, before_layer);
    assert_ne!(footprint_pad_size(&after, "1"), before_pad_one);
    assert_eq!(footprint_pad_size(&after, "1"), (2_000_000, 1_500_000));
    assert_ne!(footprint_models(&after), before_models);
    assert_eq!(
        footprint_models(&after)[0].filename,
        "../models/revision-b.step"
    );
    assert!(
        footprint_text_stroke_widths(&after).contains(&110_000),
        "explicit fab text thickness was not preserved"
    );

    let converged = mcp.tool(
        "update_footprints_from_library",
        json!({
            "board": board,
            "references": [reference],
            "dry_run": true
        }),
    );
    let converged: Value =
        serde_json::from_str(converged["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(converged["status"], "noop", "{converged}");

    ipc.save_board().unwrap();
    let saved_converged = mcp.tool(
        "update_footprints_from_library",
        json!({
            "board": board,
            "references": [reference],
            "dry_run": true
        }),
    );
    let saved_converged: Value =
        serde_json::from_str(saved_converged["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        saved_converged["status"], "noop",
        "KiCad save changed the rebuilt fab text: {saved_converged}"
    );
    mcp.tool("load_toolset", json!({"name": "verification"}));
    let drc = mcp.tool("run_drc", footprint_mismatch_drc_arguments(&board));
    let drc: Value = serde_json::from_str(drc["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        drc["violations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|violation| {
                !violation["description"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("doesn't match the copy in the library")
            }),
        "{drc}"
    );

    // Replace the test library input with an existing KiCad-authored capture
    // that has a Datasheet. KiCad returns that field on the placed instance.
    let socket_fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-core/tests/fixtures/socket_kicad10.kicad_mod");
    std::fs::copy(socket_fixture, &footprint_path).unwrap();
    let before_reset = live_footprint(&ipc, &board, reference);
    let datasheet_of = |footprint: &kiapi::board::types::FootprintInstance| {
        footprint
            .datasheet_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.clone())
    };
    assert_ne!(
        datasheet_of(&before_reset).as_deref(),
        Some("new-datasheet.pdf")
    );
    let mut request = json!({
        "board": board,
        "references": [reference],
        "reset_text_content": true,
    });
    let plan = tool_body(&mcp.tool("update_footprints_from_library", request.clone()));
    assert_eq!(plan["status"], "ready", "{plan}");
    request["dry_run"] = json!(false);
    request["expected_plan_revision"] = plan["plan_revision"].clone();
    let reset = tool_body(&mcp.tool("update_footprints_from_library", request));
    assert_eq!(reset["status"], "applied");
    assert_eq!(reset["outcome"]["status"], "complete");
    let after_reset = live_footprint(&ipc, &board, reference);
    assert_eq!(
        datasheet_of(&after_reset).as_deref(),
        Some("new-datasheet.pdf")
    );
}

/// Pad 1's custom pad stack copper, in layer order: each layer's name, shape and
/// width in nm, as a live footprint reports it.
fn live_custom_copper(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, i32, i64)> {
    let pad = footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .find(|pad| pad.number == "1")
        .unwrap();
    let stack = pad.pad_stack.unwrap();
    assert_eq!(
        stack.r#type,
        kiapi::board::types::PadStackType::PstCustom as i32
    );
    let mut copper = stack
        .copper_layers
        .into_iter()
        .map(|layer| {
            (
                layer.layer,
                layer.shape,
                layer.size.map_or(0, |size| size.x_nm),
            )
        })
        .collect::<Vec<_>>();
    copper.sort();
    copper
        .into_iter()
        .map(|(layer, shape, width)| {
            let layer = kiapi::board::types::BoardLayer::try_from(layer).unwrap();
            (
                copperpour_ipc::builders::layer_name(layer)
                    .unwrap()
                    .to_string(),
                shape,
                width,
            )
        })
        .collect()
}

/// A library footprint with a custom pad stack (#1180), placed on both sides of
/// a 4-layer board and refreshed, against KiCad's own model of it: the layers
/// KiCad holds after its flip, the layers it writes on save, and, on the
/// front, its DRC library check, which compares each copper layer of each
/// pad.
#[test]
#[ignore = "requires a running KiCad GUI and a disposable 4-layer board with a project"]
fn custom_padstack_places_and_refreshes_on_both_sides() {
    use kiapi::board::types::PadStackShape::{PssCircle, PssRectangle};

    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let project = board.with_extension("kicad_pro");
    assert!(
        project.is_file(),
        "the disposable board needs a sibling .kicad_pro"
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let library_dir = board.parent().unwrap().join("custom-padstack.pretty");
    let footprint_path = library_dir.join("PinHeader_1x03_P2.54mm_Vertical.kicad_mod");
    let library_id = "custom-padstack:PinHeader_1x03_P2.54mm_Vertical";

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // Pad 1: In1.Cu a 1.2 mm circle, In2.Cu made a 1.5 mm square here, and
    // every other layer the pad's 1.7 mm square, In3.Cu to In30.Cu among them,
    // which a 4-layer board lacks.
    let fixture =
        include_str!("../../copperpour-core/tests/fixtures/padstacks_custom_kicad10.kicad_mod");
    let in2 = fixture.find("(layer \"In2.Cu\"").unwrap();
    let source = format!(
        "{}{}",
        &fixture[..in2],
        fixture[in2..].replacen("(size 1.7 1.7)", "(size 1.5 1.5)", 1)
    );
    std::fs::create_dir_all(&library_dir).unwrap();
    std::fs::write(&footprint_path, &source).unwrap();
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool(
        "load_toolset",
        json!({"name": ["library", "pcb_components", "verification"]}),
    );
    mcp.tool(
        "register_footprint_library",
        json!({
            "library_path": library_dir,
            "nickname": "custom-padstack",
            "scope": "project",
            "project": project
        }),
    );
    for (reference, x, rotation, layer) in [("J1", 100.0, 0.0, "F.Cu"), ("J2", 110.0, 90.0, "B.Cu")]
    {
        let placed = tool_body(&mcp.tool(
            "place_component",
            json!({
                "board": board,
                "footprint": library_id,
                "reference": reference,
                "x": x,
                "y": 100.0,
                "rotation": rotation,
                "layer": layer
            }),
        ));
        assert!(placed.get("not_carried").is_none(), "{placed}");
    }

    let rect = |layer: &str, width| (layer.to_string(), PssRectangle as i32, width);
    let circle = |layer: &str, width| (layer.to_string(), PssCircle as i32, width);
    // On the front KiCad keeps every layer the library names.
    let front = live_custom_copper(&live_footprint(&ipc, &board, "J1"));
    assert_eq!(front.len(), 32, "{front:?}");
    assert_eq!(
        front[1..3],
        [circle("In1.Cu", 1_200_000), rect("In2.Cu", 1_500_000)]
    );
    // Its flip of the board's layers moves In1.Cu's circle to In2.Cu and
    // In2.Cu's square to In1.Cu.
    assert_eq!(
        live_custom_copper(&live_footprint(&ipc, &board, "J2")),
        [
            rect("F.Cu", 1_700_000),
            rect("In1.Cu", 1_500_000),
            circle("In2.Cu", 1_200_000),
            rect("B.Cu", 1_700_000)
        ]
    );

    let plan = |mcp: &mut McpProcess, references: &[&str]| {
        tool_body(&mcp.tool(
            "update_footprints_from_library",
            json!({"board": board, "references": references, "dry_run": true}),
        ))
    };
    let apply = |mcp: &mut McpProcess, plan: &Value| {
        let mut request = json!({"board": board, "references": ["J1", "J2"], "dry_run": false});
        request["expected_plan_revision"] = plan["plan_revision"].clone();
        let applied = tool_body(&mcp.tool("update_footprints_from_library", request));
        assert_eq!(applied["status"], "applied", "{applied}");
        assert_eq!(applied["outcome"]["status"], "complete", "{applied}");
    };
    // KiCad's library check flips its own copy of the library footprint for
    // J2, folding In2.Cu to In30.Cu onto In1.Cu in no set order on 4 layers
    // (`BOARD::FlipLayer`). With this library's own In2.Cu that copy is not
    // what the flip gives, so the check speaks for J1 alone.
    let j1_differs_from_library = |mcp: &mut McpProcess| {
        ipc.save_board().unwrap();
        let mut request = footprint_mismatch_drc_arguments(&board);
        request["rules"] = json!(["lib_footprint_mismatch", "lib_footprint_issues"]);
        let drc = tool_body(&mcp.tool("run_drc", request));
        let violations = drc["violations"].as_array().unwrap();
        assert!(
            violations
                .iter()
                .all(|violation| violation["rule"] == "lib_footprint_mismatch"),
            "{drc}"
        );
        violations
            .iter()
            .any(|violation| violation["items"][0]["description"] == "Footprint J1")
    };
    // The front refresh compares the board's layers alone.
    let front_plan = plan(&mut mcp, &["J1"]);
    assert_eq!(front_plan["status"], "noop", "{front_plan}");
    // A footprint KiCad has just flipped holds its drill and pad layers as
    // flipped until the board is reopened, so its first refresh may rebuild it.
    let both = plan(&mut mcp, &["J1", "J2"]);
    if both["status"] == "ready" {
        apply(&mut mcp, &both);
    }
    let both = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(both["status"], "noop", "{both}");
    assert!(!j1_differs_from_library(&mut mcp));
    // KiCad writes the board's layers alone.
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let saved = |reference: &str| {
        footprint(&tree, reference)
            .find_all("pad")
            .into_iter()
            .find(|pad| pad.get(1).and_then(SexpNode::as_str) == Some("1"))
            .unwrap()
            .find("padstack")
            .unwrap()
            .find_all("layer")
            .into_iter()
            .map(|layer| {
                let shape = layer.find("shape").and_then(|shape| shape.get(1)?.as_str());
                format!(
                    "{} {}",
                    layer.get(1).and_then(SexpNode::as_str).unwrap(),
                    shape.unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(saved("J1"), ["In1.Cu circle", "In2.Cu rect", "B.Cu rect"]);
    assert_eq!(saved("J2"), ["In1.Cu rect", "In2.Cu circle", "B.Cu rect"]);

    // A smaller inner circle: KiCad's library check sees J1 differ, the
    // refresh plans both, and KiCad holds the update it sends.
    std::fs::write(
        &footprint_path,
        source.replacen("(size 1.2 1.2)", "(size 1.1 1.1)", 1),
    )
    .unwrap();
    assert!(j1_differs_from_library(&mut mcp));
    let changed = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(changed["status"], "ready", "{changed}");
    assert_eq!(changed["coverage"]["changed"]["planned"], 2, "{changed}");
    apply(&mut mcp, &changed);
    assert_eq!(
        live_custom_copper(&live_footprint(&ipc, &board, "J2"))[2],
        circle("In2.Cu", 1_100_000)
    );
    let both = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(both["status"], "noop", "{both}");
    assert!(!j1_differs_from_library(&mut mcp));
}

/// Each pad's custom primitives on each copper layer of a live footprint,
/// sorted by pad and layer, with what KiCad assigns a primitive itself left
/// out: its id, parent, net and layer, which `PCB_SHAPE::Flip` moves to B.Cu
/// and KiCad's library check does not compare (`primitiveNeedsUpdate`).
fn live_custom_primitives(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, i32, Vec<Vec<u8>>)> {
    let mut primitives = Vec::new();
    for item in &footprint.definition.as_ref().unwrap().items {
        if !item.type_url.ends_with("kiapi.board.types.Pad") {
            continue;
        }
        let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
        for layer in pad.pad_stack.unwrap().copper_layers {
            if layer.custom_shapes.is_empty() {
                continue;
            }
            let shapes = layer
                .custom_shapes
                .into_iter()
                .map(|shape| shape.shape.unwrap().encode_to_vec())
                .collect();
            primitives.push((pad.number.clone(), layer.layer, shapes));
        }
    }
    primitives.sort();
    primitives
}

/// A library footprint with custom-shaped pad stack copper and a plain custom
/// pad (#1180), placed on both sides of a 4-layer board and refreshed: on the
/// back, the refresh mirrors each custom primitive as KiCad's own flip does,
/// and KiCad's DRC library check, which flips its own copy of the library
/// footprint, finds both footprints the same as the library.
#[test]
#[ignore = "requires a running KiCad GUI and a disposable 4-layer board with a project"]
fn custom_padstack_shapes_place_and_refresh_on_both_sides() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let project = board.with_extension("kicad_pro");
    assert!(
        project.is_file(),
        "the disposable board needs a sibling .kicad_pro"
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let library_dir = board.parent().unwrap().join("custom-shapes.pretty");
    let footprint_path = library_dir.join("PinHeader_1x03_P2.54mm_Vertical.kicad_mod");
    let library_id = "custom-shapes:PinHeader_1x03_P2.54mm_Vertical";

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let source = include_str!(
        "../../copperpour-core/tests/fixtures/padstacks_custom_shapes_kicad10.kicad_mod"
    );
    std::fs::create_dir_all(&library_dir).unwrap();
    std::fs::write(&footprint_path, source).unwrap();
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool(
        "load_toolset",
        json!({"name": ["library", "pcb_components", "verification"]}),
    );
    mcp.tool(
        "register_footprint_library",
        json!({
            "library_path": library_dir,
            "nickname": "custom-shapes",
            "scope": "project",
            "project": project
        }),
    );
    for (reference, x, rotation, layer) in [("J1", 100.0, 0.0, "F.Cu"), ("J2", 110.0, 90.0, "B.Cu")]
    {
        let placed = tool_body(&mcp.tool(
            "place_component",
            json!({
                "board": board,
                "footprint": library_id,
                "reference": reference,
                "x": x,
                "y": 100.0,
                "rotation": rotation,
                "layer": layer
            }),
        ));
        assert!(placed.get("not_carried").is_none(), "{placed}");
    }
    // KiCad's own flip of J2: pad 1's In1.Cu and B.Cu on In2_Cu and F_Cu,
    // pad 2's front and back swapped, and pad 3's own shape.
    let flipped_by_kicad = live_custom_primitives(&live_footprint(&ipc, &board, "J2"));
    let layers = flipped_by_kicad
        .iter()
        .map(|(pad, layer, _)| (pad.as_str(), *layer))
        .collect::<Vec<_>>();
    use kiapi::board::types::BoardLayer::{BlBCu, BlFCu, BlIn2Cu};
    assert_eq!(
        layers,
        [
            ("1", BlFCu as i32),
            ("1", BlIn2Cu as i32),
            ("2", BlFCu as i32),
            ("2", BlBCu as i32),
            ("3", BlFCu as i32)
        ]
    );

    let plan = |mcp: &mut McpProcess, references: &[&str]| {
        tool_body(&mcp.tool(
            "update_footprints_from_library",
            json!({"board": board, "references": references, "dry_run": true}),
        ))
    };
    let apply = |mcp: &mut McpProcess, plan: &Value| {
        let mut request = json!({"board": board, "references": ["J1", "J2"], "dry_run": false});
        request["expected_plan_revision"] = plan["plan_revision"].clone();
        let applied = tool_body(&mcp.tool("update_footprints_from_library", request));
        assert_eq!(applied["status"], "applied", "{applied}");
        assert_eq!(applied["outcome"]["status"], "complete", "{applied}");
    };
    // KiCad's library check, which flips its own copy of the library
    // footprint for J2: the references it finds different from the library.
    let differ_from_library = |mcp: &mut McpProcess| {
        ipc.save_board().unwrap();
        let mut request = footprint_mismatch_drc_arguments(&board);
        request["rules"] = json!(["lib_footprint_mismatch", "lib_footprint_issues"]);
        let drc = tool_body(&mcp.tool("run_drc", request));
        let violations = drc["violations"].as_array().unwrap();
        assert!(
            violations
                .iter()
                .all(|violation| violation["rule"] == "lib_footprint_mismatch"),
            "{drc}"
        );
        let mut references = violations
            .iter()
            .map(|violation| {
                violation["items"][0]["description"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        references.sort();
        references
    };
    let front_plan = plan(&mut mcp, &["J1"]);
    assert_eq!(front_plan["status"], "noop", "{front_plan}");
    // A footprint KiCad has just flipped holds its drill and pad layers as
    // flipped until the board is reopened, so its first refresh may rebuild it.
    let both = plan(&mut mcp, &["J1", "J2"]);
    if both["status"] == "ready" {
        apply(&mut mcp, &both);
    }
    let both = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(both["status"], "noop", "{both}");
    // The refresh's mirror is KiCad's flip.
    assert_eq!(
        live_custom_primitives(&live_footprint(&ipc, &board, "J2")),
        flipped_by_kicad
    );
    assert_eq!(differ_from_library(&mut mcp), Vec::<String>::new());

    // A moved primitive on pad 1's In1.Cu and on pad 3: KiCad's library check
    // sees both footprints differ, the refresh plans both, and KiCad holds the
    // update it sends.
    assert_eq!(source.matches("(xy 0.8 1.1)").count(), 1);
    assert_eq!(source.matches("(end 0.6 1)").count(), 1);
    std::fs::write(
        &footprint_path,
        source
            .replace("(xy 0.8 1.1)", "(xy 0.7 1.1)")
            .replace("(end 0.6 1)", "(end 0.6 0.9)"),
    )
    .unwrap();
    assert_eq!(
        differ_from_library(&mut mcp),
        ["Footprint J1", "Footprint J2"]
    );
    let changed = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(changed["status"], "ready", "{changed}");
    assert_eq!(changed["coverage"]["changed"]["planned"], 2, "{changed}");
    apply(&mut mcp, &changed);
    let both = plan(&mut mcp, &["J1", "J2"]);
    assert_eq!(both["status"], "noop", "{both}");
    assert_eq!(differ_from_library(&mut mcp), Vec::<String>::new());
}

/// What a real KiCad puts in `DocumentSpecifier`, recorded rather than assumed.
///
/// The ambiguity gate in `find_open_board` refuses whenever an open PCB
/// document cannot be placed on disk, and the shapes it refuses were derived
/// from the vendored proto's own contract — `board_filename` is documented as
/// "a PCB with a given filename, e.g. `board.kicad_pcb`", with
/// `ProjectSpecifier.path` supplying the directory. A gate built on that
/// reading is only as good as the reading, so this prints every field of every
/// open document and then asserts the property the gate depends on: a live
/// KiCad's open-document list is one Copperpour can resolve in full.
///
/// Run it against a KiCad holding the disposable board:
///
/// ```text
/// KICAD_API_SOCKET=… COPPERPOUR_LIVE_KICAD_BOARD=… \
///   cargo test -p copperpour --test live_kicad_tools -- --ignored --nocapture \
///   real_kicad_open_documents_resolve_to_comparable_paths
/// ```
#[test]
#[ignore = "requires a running KiCad GUI with a board open and its API socket"]
fn real_kicad_open_documents_resolve_to_comparable_paths() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);

    let documents = ipc.get_open_documents().expect("KiCad answered");
    assert!(
        !documents.is_empty(),
        "open the disposable board in KiCad before running this"
    );
    for document in &documents {
        println!(
            "open PCB document: type={} identifier={:?} project={:?}",
            document.r#type, document.identifier, document.project
        );
    }

    // The property the gate rests on: against a real KiCad, the requested
    // board is positively identified rather than refused as ambiguous.
    ipc.find_open_board(&board)
        .unwrap_or_else(|error| panic!("KiCad's open-document list was not resolvable: {error:#}"));

    // And a board that is genuinely not open is reported as such, not as an
    // ambiguity — the distinction that decides whether a file write may run.
    let absent = board.with_file_name("copperpour-not-open-probe.kicad_pcb");
    let error = ipc
        .find_open_board(&absent)
        .expect_err("that board is not open");
    assert!(
        matches!(
            copperpour_ipc::IpcFailure::from_error(error),
            copperpour_ipc::IpcFailure::Target {
                error: copperpour_ipc::BoardTargetError::WrongDocument { .. },
                ..
            }
        ),
        "a complete open-document list must prove absence, not merely fail to confirm it"
    );
}

/// First KiCad release whose IPC API carries `kiapi.board.types.Table` and
/// lists `KOT_PCB_TABLE` in `GetItems` (`board_types.proto`: `Since: 10.0.7`).
const TABLES_MIN_KICAD_VERSION: (u32, u32, u32) = (10, 0, 7);

fn kicad_lists_tables(version: &copperpour_ipc::IpcKiCadVersion) -> bool {
    (version.major, version.minor, version.patch) >= TABLES_MIN_KICAD_VERSION
}

/// `get_board_extents` against a real KiCad (#688): the live answer comes from
/// KiCad, not silently from the file, and on an unedited board it agrees with
/// the saved file measured the way KiCad measures it.
///
/// The saved read cannot measure text or dimensions, so its box lies inside the
/// live one, and equals it when nothing went unmeasured.
#[test]
#[ignore = "requires a running KiCad GUI with an unedited board open and its API socket"]
fn board_extents_live_and_saved_agree_on_an_unedited_board() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD").expect("COPPERPOUR_LIVE_KICAD_BOARD must name the open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_board"}));
    let mut extents = |source: &str| -> Value {
        let result = mcp.tool(
            "get_board_extents",
            json!({"board": board, "board_source": source}),
        );
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
            .expect("get_board_extents did not return JSON")
    };
    let live = extents("live");
    let saved = extents("saved");
    println!("live:  {live}\nsaved: {saved}");

    assert_eq!(live["sources"]["bounds"], "ipc", "{live}");
    assert_eq!(saved["sources"]["bounds"], "saved_board", "{saved}");
    assert!(
        live["item_count"].as_u64().unwrap() > 0,
        "KiCad measured nothing: {live}"
    );
    assert_eq!(saved["skipped_item_count"], 0, "{saved}");
    // KiCad 10 refuses to list generators. Releases before 10.0.7 also refuse
    // tables; 10.0.7+ lists tables as `kiapi.board.types.Table`, so they are
    // measured rather than named as unavailable (#688, #757).
    let version = ipc
        .get_kicad_version()
        .expect("KiCad should report its version");
    let unavailable = live["unavailable_item_classes"]
        .as_array()
        .expect("the live answer names what KiCad would not list");
    let assert_refused = |class: &str| {
        let named = unavailable
            .iter()
            .find(|entry| entry["class"] == class)
            .unwrap_or_else(|| panic!("{class} is not named: {live}"));
        assert_eq!(named["reason"], "refused", "{live}");
        assert_eq!(named["kiapi_status"], "AS_BAD_REQUEST", "{live}");
    };
    assert_refused("generators");
    if kicad_lists_tables(&version) {
        assert!(
            unavailable.iter().all(|entry| entry["class"] != "tables"),
            "KiCad {} lists tables, so they should not be named as unavailable: {live}",
            version.full_version
        );
        if let Some(saved_tables) = saved["unmeasured_item_counts"]["tables"].as_u64() {
            assert_eq!(
                live["measured_item_counts"]["tables"],
                json!(saved_tables),
                "KiCad {} should measure every table on the board: {live}",
                version.full_version
            );
        }
    } else {
        assert_refused("tables");
    }
    assert_eq!(saved["unavailable_item_classes"], json!([]), "{saved}");

    let coordinate = |body: &Value, key: &str| body[key].as_f64().unwrap();
    let tolerance = 1e-4;
    assert!(coordinate(&saved, "x_min") >= coordinate(&live, "x_min") - tolerance);
    assert!(coordinate(&saved, "y_min") >= coordinate(&live, "y_min") - tolerance);
    assert!(coordinate(&saved, "x_max") <= coordinate(&live, "x_max") + tolerance);
    assert!(coordinate(&saved, "y_max") <= coordinate(&live, "y_max") + tolerance);
    if saved["unmeasured_item_counts"] == json!({}) {
        for key in ["x_min", "y_min", "x_max", "y_max"] {
            let off = (coordinate(&saved, key) - coordinate(&live, key)).abs();
            assert!(
                off <= tolerance,
                "{key} differs by {off} mm\n{live}\n{saved}"
            );
        }
    }
}

/// On KiCad 10.0.7+, a board containing a table gets that table measured in
/// live `get_board_extents` (`measured_item_counts.tables` and the returned
/// box), and `tables` is not listed in `unavailable_item_classes` (#757).
#[test]
#[ignore = "requires a running KiCad 10.0.7+ GUI with a disposable board open and its API socket"]
fn board_extents_measures_a_table_on_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let document = {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            match ipc.find_open_board(&board) {
                Ok(doc) => break doc,
                Err(error)
                    if error.to_string().contains("AS_NOT_READY")
                        && std::time::Instant::now() < deadline => {}
                Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    };
    let version = ipc
        .get_kicad_version()
        .expect("KiCad should report its version");
    if !kicad_lists_tables(&version) {
        println!(
            "skipping table measurement check on KiCad {} (< 10.0.7)",
            version.full_version
        );
        return;
    }

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_board"}));
    let mut live_extents = || -> Value {
        let result = mcp.tool(
            "get_board_extents",
            json!({"board": board, "board_source": "live"}),
        );
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
            .expect("get_board_extents did not return JSON")
    };

    let before = live_extents();
    let base_x_max = before["x_max"].as_f64().unwrap_or(100.0);
    let base_y_max = before["y_max"].as_f64().unwrap_or(100.0);
    let before_tables = before["measured_item_counts"]["tables"]
        .as_u64()
        .unwrap_or(0);

    // Place a 20x10 mm 1x1 table clearly past the board's current bottom-right.
    let table_x0 = base_x_max + 40.0;
    let table_y0 = base_y_max + 40.0;
    let table_x1 = table_x0 + 20.0;
    let table_y1 = table_y0 + 10.0;
    let table = kiapi::board::types::Table {
        column_count: 1,
        column_widths: vec![20_000_000],
        row_heights: vec![10_000_000],
        layer: kiapi::board::types::BoardLayer::BlFSilkS as i32,
        cells: vec![kiapi::board::types::TableCell {
            text_box: Some(kiapi::board::types::BoardTextBox {
                textbox: Some(kiapi::common::types::TextBox {
                    top_left: Some(copperpour_ipc::builders::vec2(table_x0, table_y0)),
                    bottom_right: Some(copperpour_ipc::builders::vec2(table_x1, table_y1)),
                    text: "T1".to_string(),
                    ..Default::default()
                }),
                layer: kiapi::board::types::BoardLayer::BlFSilkS as i32,
                ..Default::default()
            }),
            column_span: 1,
            row_span: 1,
            custom_properties: vec![],
        }],
        ..Default::default()
    };
    let created = ipc
        .create_items_in_returning(
            document.clone(),
            vec![copperpour_ipc::builders::pack_any(
                &table,
                "kiapi.board.types.Table",
            )],
        )
        .expect("KiCad 10.0.7+ should create a Table via IPC");
    let created_item = created
        .first()
        .expect("KiCad should echo the created Table item");
    assert!(
        copperpour_ipc::builders::any_is(created_item, "kiapi.board.types.Table"),
        "expected kiapi.board.types.Table, got {}",
        created_item.type_url
    );
    let created_id = kiapi::board::types::Table::decode(created_item.value.as_slice())
        .expect("created item should decode as Table")
        .id
        .expect("created table has a KIID")
        .value;

    // Clean up the test table on drop even if `live_extents()` panics.
    struct TableCleanup<'a> {
        ipc: &'a KiCadIpcClient,
        document: kiapi::common::types::DocumentSpecifier,
        id: Option<String>,
    }
    impl TableCleanup<'_> {
        fn delete_now(&mut self) {
            if let Some(id) = self.id.take() {
                self.ipc
                    .delete_items_in(self.document.clone(), vec![id])
                    .expect("failed to delete test table");
            }
        }
    }
    impl Drop for TableCleanup<'_> {
        fn drop(&mut self) {
            if let Some(id) = self.id.take() {
                let _ = self.ipc.delete_items_in(self.document.clone(), vec![id]);
            }
        }
    }
    let mut cleanup = TableCleanup {
        ipc: &ipc,
        document,
        id: Some(created_id),
    };

    let after = live_extents();
    cleanup.delete_now();
    println!("before: {before}\nafter:  {after}");

    assert_eq!(
        after["item_count"],
        json!(before["item_count"].as_u64().unwrap() + 1),
        "item_count did not include the new table: {after}"
    );
    assert_eq!(
        after["measured_item_counts"]["tables"],
        json!(before_tables + 1),
        "table was not counted as measured: {after}"
    );
    let unavailable = after["unavailable_item_classes"]
        .as_array()
        .expect("unavailable_item_classes array");
    assert!(
        unavailable.iter().all(|entry| entry["class"] != "tables"),
        "tables must not be named as unavailable on KiCad {}: {after}",
        version.full_version
    );
    assert!(
        unavailable
            .iter()
            .any(|entry| entry["class"] == "generators"),
        "generators should still be named as unavailable: {after}"
    );
    let after_x_max = after["x_max"].as_f64().unwrap();
    let after_y_max = after["y_max"].as_f64().unwrap();
    // KiCad inflates the table box by half its border stroke (~0.05 mm default).
    assert!(
        after_x_max >= table_x1 - 1e-3 && after_x_max <= table_x1 + 0.5,
        "x_max ({after_x_max}) did not match table right edge {table_x1}: {after}"
    );
    assert!(
        after_y_max >= table_y1 - 1e-3 && after_y_max <= table_y1 + 0.5,
        "y_max ({after_y_max}) did not match table bottom edge {table_y1}: {after}"
    );
}

fn tool_body(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
        .expect("the tool did not return JSON")
}

/// Every pad of a live footprint as (number, position), in KiCad's order.
fn footprint_pads(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, Option<(i64, i64)>)> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .map(|pad| (pad.number, pad.position.map(|at| (at.x_nm, at.y_nm))))
        .collect()
}

/// Whether a saved text's `(effects …)` carries `(justify … mirror …)`.
fn saved_mirrored(text: &SexpNode) -> bool {
    text.find("effects")
        .and_then(|effects| effects.find("justify"))
        .and_then(SexpNode::children)
        .is_some_and(|tokens| tokens.iter().any(|token| token.as_str() == Some("mirror")))
}

fn assert_mm(body: &Value, key: &str, expected: f64) {
    let actual = body[key]
        .as_f64()
        .unwrap_or_else(|| panic!("{key} missing: {body}"));
    assert!(
        (actual - expected).abs() < 1e-6,
        "{key}: expected {expected}, got {actual}: {body}"
    );
}

/// The `pcb_text` tools against a real KiCad (#97): a placed footprint's
/// Reference and Value fields and one board text are edited in place. Each
/// edit must be proven by KiCad's own readback, asking again must send
/// nothing, the footprint's identity, pose and pads must not move, and a
/// KiCad save must write what the readback reported, including the raw
/// `${REVISION}` variable.
///
/// It places a resistor and adds a board text, so run it against a fresh
/// disposable board:
///
/// ```text
/// KICAD_API_SOCKET=… COPPERPOUR_LIVE_KICAD_BOARD=… \
///   cargo test -p copperpour --test live_kicad_tools -- --ignored --nocapture \
///   pcb_text_edits_round_trip_through_live_kicad
/// ```
#[test]
#[ignore = "requires a running KiCad GUI, API socket, disposable open board, and standard footprint libraries"]
fn pcb_text_edits_round_trip_through_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let reference = test_env("LIVE_KICAD_TEXT_REFERENCE").unwrap_or_else(|| "R910".to_string());
    let label = "Rev ${REVISION} pcb_text";

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_components", "pcb_text"] {
        mcp.tool("load_toolset", json!({"name": toolset}));
    }
    let placed = tool_body(&mcp.tool(
        "place_component",
        json!({
            "board": board,
            "footprint": "Resistor_SMD:R_0402_1005Metric",
            "reference": reference,
            "x": 60.0,
            "y": 40.0,
            "rotation": 0.0,
            "layer": "F.Cu"
        }),
    ));
    assert_eq!(placed["placed"], reference, "{placed}");
    let added = tool_body(&mcp.tool(
        "add_board_text",
        json!({"board": board, "text": label, "x": 60.0, "y": 50.0, "layer": "B.SilkS", "size": 1.5}),
    ));
    assert_eq!(added["source"], "ipc", "{added}");
    // The saved-file variable check needs the text on disk first.
    ipc.save_board().expect("failed to save live board");
    let pristine = live_footprint(&ipc, &board, &reference);

    // Reference field: move, rotate, resize, restyle, and flip to the back.
    let edit = json!({
        "board": board, "reference": reference, "field": "reference",
        "x": 61.5, "y": 38.0, "rotation": 90.0, "size_x": 0.8, "size_y": 1.2,
        "bold": true, "layer": "B.SilkS", "mirror": "auto"
    });
    let body = tool_body(&mcp.tool("edit_footprint_field", edit.clone()));
    println!("edit_footprint_field reference: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    let after = &body["after"];
    assert_mm(after, "x_mm", 61.5);
    assert_mm(after, "y_mm", 38.0);
    assert_mm(after, "angle_degrees", 90.0);
    assert_mm(after, "size_x_mm", 0.8);
    assert_mm(after, "size_y_mm", 1.2);
    assert_eq!(after["layer"], "B.SilkS", "{body}");
    assert_eq!(after["mirrored"], true, "{body}");
    assert_eq!(after["bold"], true, "{body}");
    assert_eq!(after["text"], reference, "{body}");
    assert_eq!(body["mirror"]["side"], "back", "{body}");

    let again = tool_body(&mcp.tool("edit_footprint_field", edit));
    assert_eq!(
        again["status"], "unchanged",
        "asking again must send nothing: {again}"
    );

    // Value field: flip its visibility. Whether place_component leaves it
    // shown is its own business (#157), so read it first.
    let fields = tool_body(&mcp.tool(
        "list_footprint_fields",
        json!({"board": board, "reference": reference}),
    ));
    let value_shown = fields["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["field"] == "value")
        .unwrap_or_else(|| panic!("no value field listed: {fields}"))["visible"]
        .as_bool()
        .unwrap();
    let body = tool_body(&mcp.tool(
        "edit_footprint_field",
        json!({"board": board, "reference": reference, "field": "value", "visible": !value_shown}),
    ));
    println!("edit_footprint_field value: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["before"]["visible"], value_shown, "{body}");
    assert_eq!(body["after"]["visible"], !value_shown, "{body}");

    // The footprint itself did not move.
    let live = live_footprint(&ipc, &board, &reference);
    assert_eq!(live.id, pristine.id, "the footprint's KIID changed");
    assert_eq!(live.position, pristine.position);
    assert_eq!(live.orientation, pristine.orientation);
    assert_eq!(live.layer, pristine.layer);
    assert_eq!(footprint_pads(&live), footprint_pads(&pristine));

    // Board text: mirror it where it is, then move it to the front.
    let listing = tool_body(&mcp.tool("list_board_texts", json!({"board": board})));
    let uuid = listing["texts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|text| text["text"] == label)
        .unwrap_or_else(|| panic!("the added text is not listed raw: {listing}"))["uuid"]
        .as_str()
        .unwrap()
        .to_string();

    let body = tool_body(&mcp.tool(
        "edit_board_text",
        json!({"board": board, "uuid": uuid, "x": 62.0, "y": 52.0, "bold": true, "mirror": "auto"}),
    ));
    println!("edit_board_text back: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["text_check"], "matches_saved_file", "{body}");
    assert_eq!(body["after"]["text"], label, "{body}");
    assert_eq!(body["after"]["mirrored"], true, "{body}");
    assert_eq!(body["after"]["bold"], true, "{body}");
    assert_mm(&body["after"], "x_mm", 62.0);
    assert_mm(&body["after"], "y_mm", 52.0);

    let body = tool_body(&mcp.tool(
        "edit_board_text",
        json!({"board": board, "uuid": uuid, "layer": "F.SilkS", "mirror": "auto"}),
    ));
    println!("edit_board_text front: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["after"]["layer"], "F.SilkS", "{body}");
    assert_eq!(body["after"]["mirrored"], false, "{body}");
    assert_eq!(body["after"]["text"], label, "{body}");

    // A KiCad save writes what the readback reported.
    ipc.save_board().expect("failed to save live board");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let saved = footprint(&tree, &reference);
    let at = saved.find("at").expect("saved footprint has no position");
    assert_eq!(
        (at.get_f64(1), at.get_f64(2)),
        (Some(60.0), Some(40.0)),
        "the footprint moved in the saved file"
    );
    let property = |name: &str| {
        saved
            .find_all("property")
            .into_iter()
            .find(|property| property.get(1).and_then(SexpNode::as_str) == Some(name))
            .unwrap_or_else(|| panic!("saved footprint has no {name} property"))
    };
    let saved_reference = property("Reference");
    assert_eq!(saved_reference.find_str("layer"), Some("B.SilkS"));
    assert!(
        saved_mirrored(saved_reference),
        "Reference is not mirrored on disk"
    );
    assert_eq!(
        property("Value").find_str("hide") == Some("yes"),
        value_shown,
        "the Value field's visibility did not reach the file"
    );

    let saved_text = tree
        .find_all("gr_text")
        .into_iter()
        .find(|text| text.get(1).and_then(SexpNode::as_str) == Some(label))
        .expect("the saved board lost the raw ${REVISION} text");
    assert_eq!(saved_text.find_str("layer"), Some("F.SilkS"));
    assert!(
        !saved_mirrored(saved_text),
        "front text is still mirrored on disk"
    );
    let at = saved_text.find("at").expect("saved text has no position");
    assert_eq!((at.get_f64(1), at.get_f64(2)), (Some(62.0), Some(52.0)));
}

/// A live field's glyph size and stroke width, in nm, as KiCad reports them.
fn live_field_style(field: Option<&kiapi::board::types::Field>) -> (i64, i64, i64) {
    let attributes = field
        .and_then(|field| field.text.as_ref())
        .and_then(|text| text.text.as_ref())
        .and_then(|text| text.attributes.as_ref())
        .expect("the field has no text attributes");
    let size = attributes.size.as_ref().expect("the field has no size");
    let stroke = attributes
        .stroke_width
        .as_ref()
        .expect("the field has no stroke width");
    (size.x_nm, size.y_nm, stroke.value_nm)
}

/// `set_footprint_field_style` against a real KiCad (#520): the Reference
/// fields of two placed footprints get one size and thickness in one call.
/// KiCad's own readback must show the request, asking again must send
/// nothing, the Value fields and the footprints' pose and pads must not move,
/// and a KiCad save must write the style. KiCad 10.0.8 refuses a commit with
/// no document header while more than one editor is open, so this also proves
/// the commit names its board.
///
/// It places two resistors, so run it against a fresh disposable board:
///
/// ```text
/// KICAD_API_SOCKET=… COPPERPOUR_LIVE_KICAD_BOARD=… \
///   cargo test -p copperpour --test live_kicad_tools -- --ignored --nocapture \
///   footprint_field_style_round_trips_through_live_kicad
/// ```
#[test]
#[ignore = "requires a running KiCad GUI, API socket, disposable open board, and standard footprint libraries"]
fn footprint_field_style_round_trips_through_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let references = ["R921", "R922"];

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_components", "pcb_text"] {
        mcp.tool("load_toolset", json!({"name": toolset}));
    }
    for (index, reference) in references.iter().enumerate() {
        let placed = tool_body(&mcp.tool(
            "place_component",
            json!({
                "board": board,
                "footprint": "Resistor_SMD:R_0402_1005Metric",
                "reference": reference,
                "x": 70.0 + 5.0 * index as f64,
                "y": 40.0,
                "rotation": 0.0,
                "layer": "F.Cu"
            }),
        ));
        assert_eq!(placed["placed"], *reference, "{placed}");
    }
    let pristine: Vec<_> = references
        .iter()
        .map(|reference| live_footprint(&ipc, &board, reference))
        .collect();

    let request = json!({
        "board": board, "references": references, "fields": ["reference"],
        "size_x": 1.1, "size_y": 1.2, "thickness": 0.2
    });
    let body = tool_body(&mcp.tool("set_footprint_field_style", request.clone()));
    println!("set_footprint_field_style: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["source"], "ipc", "{body}");
    assert_eq!(body["undo"], "one KiCad undo step", "{body}");
    assert_eq!(body["fallback_reason"], Value::Null, "{body}");
    assert_eq!(body["skipped"], json!([]), "{body}");
    assert_eq!(body["count"], 2, "{body}");
    let fields = body["fields"].as_array().unwrap();
    for (field, reference) in fields.iter().zip(references) {
        assert_eq!(field["footprint"], reference, "{body}");
        assert_eq!(field["field"], "reference", "{body}");
        assert_mm(&field["after"], "size_x_mm", 1.1);
        assert_mm(&field["after"], "size_y_mm", 1.2);
        assert_mm(&field["after"], "thickness_mm", 0.2);
    }

    let again = tool_body(&mcp.tool("set_footprint_field_style", request));
    assert_eq!(
        again["status"], "unchanged",
        "asking again must send nothing: {again}"
    );

    // KiCad's own readback: the Reference fields changed, nothing else did.
    for (reference, before) in references.iter().zip(&pristine) {
        let live = live_footprint(&ipc, &board, reference);
        assert_eq!(
            live_field_style(live.reference_field.as_ref()),
            (1_100_000, 1_200_000, 200_000),
            "{reference}'s Reference field"
        );
        assert_eq!(
            live.value_field, before.value_field,
            "{reference}'s Value field moved"
        );
        assert_eq!(live.id, before.id, "{reference}'s KIID changed");
        assert_eq!(live.position, before.position);
        assert_eq!(live.orientation, before.orientation);
        assert_eq!(live.layer, before.layer);
        assert_eq!(footprint_pads(&live), footprint_pads(before));
    }

    // A KiCad save writes the style.
    ipc.save_board().expect("failed to save live board");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    for reference in references {
        let saved = footprint(&tree, reference);
        let font = saved
            .find_all("property")
            .into_iter()
            .find(|property| property.get(1).and_then(SexpNode::as_str) == Some("Reference"))
            .and_then(|property| property.find("effects"))
            .and_then(|effects| effects.find("font"))
            .unwrap_or_else(|| panic!("{reference}'s saved Reference has no font"));
        // KiCad writes `(size <height> <width>)`.
        let size = font.find("size").expect("saved font has no size");
        assert_eq!((size.get_f64(1), size.get_f64(2)), (Some(1.2), Some(1.1)));
        assert_eq!(
            font.find("thickness")
                .and_then(|thickness| thickness.get_f64(1)),
            Some(0.2)
        );
    }
}

/// `set_footprint_field_style` with a layer, visibility and the mirror flag
/// against a real KiCad: R931 on the front and R932 placed on the back. One
/// call names `F.Fab` as on a front-side footprint, so R931's Reference lands
/// on `F.Fab` and R932's on `B.Fab`, as KiCad's Flip puts a back footprint's
/// texts, each keeping its mirror flag. Mirror 'auto' then has nothing to
/// change, a second call hides both Values, KiCad's own readback must show
/// all of it with the footprints' pose and pads unmoved, and a KiCad save
/// must write it.
///
/// It places two resistors, so run it against a fresh disposable board:
///
/// ```text
/// KICAD_API_SOCKET=… COPPERPOUR_LIVE_KICAD_BOARD=… \
///   cargo test -p copperpour --test live_kicad_tools -- --ignored --nocapture \
///   footprint_field_layer_and_visibility_round_trip_through_live_kicad
/// ```
#[test]
#[ignore = "requires a running KiCad GUI, API socket, disposable open board, and standard footprint libraries"]
fn footprint_field_layer_and_visibility_round_trip_through_live_kicad() {
    use kiapi::board::types::BoardLayer;
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let placements = [("R931", "F.Cu"), ("R932", "B.Cu")];
    let references = placements.map(|(reference, _)| reference);

    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match ipc.find_open_board(&board) {
            Ok(_) => break,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_components", "pcb_text"] {
        mcp.tool("load_toolset", json!({"name": toolset}));
    }
    for (index, (reference, layer)) in placements.iter().enumerate() {
        let placed = tool_body(&mcp.tool(
            "place_component",
            json!({
                "board": board,
                "footprint": "Resistor_SMD:R_0402_1005Metric",
                "reference": reference,
                "x": 70.0 + 5.0 * index as f64,
                "y": 50.0,
                "rotation": 0.0,
                "layer": layer
            }),
        ));
        assert_eq!(placed["placed"], *reference, "{placed}");
    }
    let pristine: Vec<_> = references
        .iter()
        .map(|reference| live_footprint(&ipc, &board, reference))
        .collect();
    let text = |field: Option<&kiapi::board::types::Field>| {
        field
            .and_then(|field| field.text.clone())
            .expect("the field has no text")
    };
    let mirrored = |text: &kiapi::board::types::BoardText| {
        text.text
            .as_ref()
            .and_then(|body| body.attributes.as_ref())
            .expect("the field has no text attributes")
            .mirrored
    };
    // As KiCad places them: the back footprint's Reference on B.SilkS,
    // mirrored.
    assert_eq!(
        pristine
            .iter()
            .map(|footprint| {
                let reference = text(footprint.reference_field.as_ref());
                (reference.layer, mirrored(&reference))
            })
            .collect::<Vec<_>>(),
        [
            (BoardLayer::BlFSilkS as i32, false),
            (BoardLayer::BlBSilkS as i32, true)
        ]
    );

    let request = json!({
        "board": board, "references": references, "fields": ["reference"],
        "layer": "F.Fab"
    });
    let body = tool_body(&mcp.tool("set_footprint_field_style", request.clone()));
    println!("set_footprint_field_style layer: {body}");
    assert_eq!(body["status"], "applied", "{body}");
    assert_eq!(body["source"], "ipc", "{body}");
    assert_eq!(body["undo"], "one KiCad undo step", "{body}");
    assert_eq!(body["changed_count"], 2, "{body}");
    for (field, (reference, layer, mirrored)) in body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .zip([("R931", "F.Fab", false), ("R932", "B.Fab", true)])
    {
        assert_eq!(field["footprint"], reference, "{body}");
        assert_eq!(field["after"]["layer"], layer, "{body}");
        assert_eq!(field["after"]["mirrored"], mirrored, "{body}");
        assert_eq!(field["after"]["visible"], field["before"]["visible"]);
    }
    let again = tool_body(&mcp.tool("set_footprint_field_style", request));
    assert_eq!(again["status"], "unchanged", "asking again: {again}");
    let auto = tool_body(&mcp.tool(
        "set_footprint_field_style",
        json!({ "board": board, "references": references, "mirror": "auto" }),
    ));
    assert_eq!(
        auto["status"], "unchanged",
        "each flag already matches its side: {auto}"
    );

    let hidden = tool_body(&mcp.tool(
        "set_footprint_field_style",
        json!({
            "board": board, "references": references, "fields": ["value"],
            "visible": false
        }),
    ));
    println!("set_footprint_field_style visible: {hidden}");
    assert_eq!(hidden["status"], "applied", "{hidden}");
    for field in hidden["fields"].as_array().unwrap() {
        assert_eq!(field["after"]["visible"], false, "{hidden}");
    }

    // KiCad's own readback.
    for ((reference, before), (layer, mirror)) in references
        .iter()
        .zip(&pristine)
        .zip([(BoardLayer::BlFFab, false), (BoardLayer::BlBFab, true)])
    {
        let live = live_footprint(&ipc, &board, reference);
        let live_reference = text(live.reference_field.as_ref());
        assert_eq!(
            live_reference.layer, layer as i32,
            "{reference}'s Reference"
        );
        assert_eq!(mirrored(&live_reference), mirror, "{reference}'s Reference");
        let value = live.value_field.as_ref().unwrap();
        assert!(!value.visible, "{reference}'s Value is still shown");
        assert_eq!(
            value.text,
            before.value_field.as_ref().unwrap().text,
            "{reference}'s Value text changed beyond its visibility"
        );
        assert_eq!(live.id, before.id, "{reference}'s KIID changed");
        assert_eq!(live.position, before.position);
        assert_eq!(live.orientation, before.orientation);
        assert_eq!(live.layer, before.layer);
        assert_eq!(footprint_pads(&live), footprint_pads(before));
    }

    // A KiCad save writes the layers and the hidden Values.
    ipc.save_board().expect("failed to save live board");
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    for (reference, layer) in references.iter().zip(["F.Fab", "B.Fab"]) {
        let saved = footprint(&tree, reference);
        let property = |name: &str| {
            saved
                .find_all("property")
                .into_iter()
                .find(|property| property.get(1).and_then(SexpNode::as_str) == Some(name))
                .unwrap_or_else(|| panic!("{reference} has no saved {name}"))
        };
        assert_eq!(
            property("Reference")
                .find("layer")
                .and_then(|layer| layer.get(1).and_then(SexpNode::as_str).map(str::to_string)),
            Some(layer.to_string())
        );
        assert_eq!(
            property("Value")
                .find("hide")
                .and_then(|hide| hide.get(1).and_then(SexpNode::as_str).map(str::to_string)),
            Some("yes".to_string()),
            "{reference}'s saved Value is not hidden"
        );
    }
}

fn footprint_mismatch_drc_arguments(board: &std::path::Path) -> Value {
    json!({
        "board": board,
        "severity": "info",
        "rules": ["lib_footprint_mismatch"],
        "limit": 100
    })
}

/// Precondition guard for `footprint_library_update_apply_then_dry_run_is_noop`,
/// deliberately **not** `#[ignore]`d so CI catches schema drift (#758).
#[tokio::test]
async fn footprint_mismatch_drc_arguments_pass_served_schema_gate() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("fixture.kicad_pcb");
    std::fs::write(
        &board,
        include_bytes!("../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb"),
    )
    .unwrap();
    let args = footprint_mismatch_drc_arguments(&board);

    let config = copperpour_core::tools::ServerConfig {
        kicad_cli: dir
            .path()
            .join("missing-kicad-cli")
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    };
    let handler = copperpour_core::mcp::handler::McpHandler::new(config)
        .await
        .unwrap();
    let load = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "load_toolset", "arguments": {"name": "verification"}}
        }))
        .await
        .expect("load_toolset receives a response");
    assert_ne!(
        load.result.as_ref().unwrap()["isError"],
        json!(true),
        "{load:?}"
    );

    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "run_drc", "arguments": args.clone()}
        }))
        .await
        .expect("run_drc receives a response");
    let result = response.result.expect("run_drc returns a tool result");
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        body["error"]["kind"],
        json!("plan_blocked"),
        "expected run_drc to pass schema and argument validation and reach kicad-cli spawn: {body}"
    );
    assert!(
        body["error"]["reasons"][0]
            .as_str()
            .unwrap_or_default()
            .contains("kicad-cli was not found"),
        "expected run_drc to reach kicad-cli spawn after validating arguments: {body}"
    );
    assert_eq!(
        args["rules"],
        json!(["lib_footprint_mismatch"]),
        "live refresh test must filter DRC to lib_footprint_mismatch"
    );
}

/// `flip_component`'s copper check against a real KiCad (#261), on
/// `issue_261_flip.kicad_pcb`: flipped to B.Cu, R1's pads land on a NET_C via
/// and a NET_C B.Cu track, which KiCad gives the pads' nets. The flip is
/// refused and a dry run reports, both leaving every net and R1's side as
/// they were; allowed, KiCad flips R1 and re-nets exactly the reported
/// copper, each item to its pad's net.
#[test]
#[ignore = "requires a running KiCad GUI with the disposable issue_261_flip board open"]
fn flip_component_refuses_pads_kicad_would_renet_copper_under() {
    let board = test_env("LIVE_KICAD_BOARD")
        .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board");
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let ready = (0..100).any(|_| {
        if ipc.ping().unwrap_or(false) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
        false
    });
    assert!(ready, "KiCad IPC socket never became ready");
    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_components"}));
    mcp.tool("load_toolset", json!({"name": "pcb_routing"}));

    // Every via's and track's net by UUID, and R1's side, as KiCad holds them.
    let held = |mcp: &mut McpProcess| {
        let mut nets = std::collections::BTreeMap::new();
        for (tool, key) in [("query_vias", "vias"), ("query_traces", "traces")] {
            let body = tool_body(&mcp.tool(tool, json!({"board": board})));
            for item in body[key].as_array().unwrap() {
                nets.insert(
                    item["uuid"].as_str().unwrap().to_string(),
                    item["net"].as_str().unwrap().to_string(),
                );
            }
        }
        let r1 = tool_body(&mcp.tool(
            "get_component_pads",
            json!({"board": board, "reference": "R1", "board_source": "live"}),
        ));
        (
            nets,
            r1["pads"][0]["layers"][0].as_str().unwrap().to_string(),
        )
    };
    let before = held(&mut mcp);
    assert_eq!(before.1, "F.Cu");
    assert!(before.0.values().all(|net| net == "NET_C"), "{before:?}");

    let refused = mcp.request(
        "tools/call",
        json!({"name": "flip_component", "arguments": {"board": board, "reference": "R1", "layer": "B.Cu"}}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let refusal = tool_body(&refused["result"]);
    assert_eq!(refusal["error"]["kind"], "plan_blocked", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|message| message.contains("Nothing was moved")),
        "{refusal}"
    );
    assert_eq!(held(&mut mcp), before, "a refused flip changed the board");

    let dry_run = tool_body(&mcp.tool(
        "flip_component",
        json!({"board": board, "reference": "R1", "layer": "B.Cu", "dry_run": true}),
    ));
    assert_eq!(dry_run["copper_check"], refusal["copper_check"]);
    assert_eq!(held(&mut mcp), before, "a dry run changed the board");

    let flipped = tool_body(&mcp.tool(
        "flip_component",
        json!({"board": board, "reference": "R1", "layer": "B.Cu", "allow_copper_conflicts": true}),
    ));
    assert_eq!(flipped["layer"], "B.Cu", "{flipped}");
    let (after, side) = held(&mut mcp);
    assert_eq!(side, "B.Cu");
    let reported: std::collections::BTreeMap<String, String> = flipped["copper_check"]["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|conflict| {
            (
                conflict["item_uuid"].as_str().unwrap().to_string(),
                conflict["pad_net"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let renetted: std::collections::BTreeMap<String, String> = after
        .into_iter()
        .filter(|(uuid, net)| before.0[uuid] != *net)
        .collect();
    assert_eq!(renetted.len(), 2, "{flipped}");
    assert_eq!(reported, renetted, "{flipped}");
}

#[test]
#[ignore = "requires a running KiCad 10.0.7+ PCB Editor with four_layer_stackup_kicad10.kicad_pcb open"]
fn add_stackup_table_round_trips_through_live_kicad() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD").expect("COPPERPOUR_LIVE_KICAD_BOARD must name the open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let document = loop {
        match ipc.find_open_board(&board) {
            Ok(doc) => break doc,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    };

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_text"}));
    let placed = tool_body(&mcp.tool(
        "add_stackup_table",
        json!({"board": board, "layer": "Dwgs.User", "x": 10.0, "y": 20.0, "units": "mm"}),
    ));
    assert_eq!(placed["source"], "ipc", "{placed}");
    assert_eq!(placed["saved"], false, "{placed}");
    assert_eq!(placed["layer"], "Dwgs.User", "{placed}");
    assert_eq!(placed["column_count"], 7, "{placed}");
    assert_eq!(placed["rows"][0][0], "Layer Name", "{placed}");
    let uuid = placed["uuid"].as_str().expect("table uuid").to_string();

    let items = ipc
        .get_items_by_id_in(document, std::slice::from_ref(&uuid))
        .expect("read back placed table");
    let table_any = items
        .iter()
        .find(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Table"))
        .expect("KiCad returned a Table");
    let table = kiapi::board::types::Table::decode(table_any.value.as_slice()).expect("decode");
    assert_eq!(table.column_count, 7);
    assert_eq!(table.column_widths.len(), 7);
    assert_eq!(table.row_heights.len(), 14);
    assert_eq!(
        table.layer,
        kiapi::board::types::BoardLayer::BlDwgsUser as i32
    );
    assert_eq!(
        table.cells.len(),
        placed["row_count"].as_u64().unwrap() as usize * 7
    );
    let cell0 = table.cells[0].text_box.as_ref().expect("cell 0");
    assert_eq!(
        cell0.layer,
        kiapi::board::types::BoardLayer::BlDwgsUser as i32
    );
    assert_eq!(cell0.textbox.as_ref().unwrap().text, "Layer Name");
    let header_thickness_align = table.cells[3]
        .text_box
        .as_ref()
        .unwrap()
        .textbox
        .as_ref()
        .unwrap()
        .attributes
        .as_ref()
        .unwrap()
        .horizontal_alignment;
    assert_eq!(
        header_thickness_align,
        kiapi::common::types::HorizontalAlignment::HaLeft as i32
    );
    let data_thickness_align = table.cells[10]
        .text_box
        .as_ref()
        .unwrap()
        .textbox
        .as_ref()
        .unwrap()
        .attributes
        .as_ref()
        .unwrap()
        .horizontal_alignment;
    assert_eq!(
        data_thickness_align,
        kiapi::common::types::HorizontalAlignment::HaRight as i32
    );
    let row_names: Vec<&str> = placed["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].as_str().unwrap())
        .collect();
    for expected_name in [
        "Dielectric 1",
        "In1.Cu",
        "Dielectric 2",
        "In2.Cu",
        "Dielectric 3",
        "B.Cu",
    ] {
        assert!(
            row_names.contains(&expected_name),
            "missing {expected_name} in {row_names:?}"
        );
    }
}

/// Issue #1657: repairing legacy-corrupted back-side footprints over live
/// KiCad IPC mirrors library pads (including drill offsets) and drawing shapes
/// onto back layers inside one checked undo commit, matching KiCad's own native
/// `FlipItems` placement baselines for both C_0603 (90°) and TO-92_HandSolder (37°).
#[test]
#[ignore = "requires a running KiCad GUI with a disposable live_ipc.kicad_pcb open"]
fn repair_corrupted_back_side_footprint_preserves_back_layers_and_fields() {
    use kiapi::board::types::{BoardGraphicShape, BoardLayer, BoardText, Footprint3DModel, Pad};
    use kiapi::common::types::LockedState;

    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD")
            .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let document = loop {
        match ipc.find_open_board(&board) {
            Ok(doc) => break doc,
            Err(error)
                if error.to_string().contains("AS_NOT_READY")
                    && std::time::Instant::now() < deadline => {}
            Err(error) => panic!("KiCad did not open the disposable board: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(250));
    };

    let library_dir = board.parent().unwrap().join("repair-back-1657.pretty");
    std::fs::create_dir_all(&library_dir).unwrap();
    std::fs::write(
        library_dir.join("C_0603_1608Metric.kicad_mod"),
        include_str!("../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"),
    )
    .unwrap();
    std::fs::write(
        library_dir.join("TO-92_HandSolder.kicad_mod"),
        include_str!("../../copperpour-core/tests/fixtures/issue_85_pad_offset.kicad_mod"),
    )
    .unwrap();

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool(
        "load_toolset",
        json!({ "name": ["library", "pcb_components"] }),
    );
    mcp.tool(
        "register_footprint_library",
        json!({
            "library_path": library_dir,
            "nickname": "RepairBack1657",
            "scope": "project",
            "project": board.with_extension("kicad_pro")
        }),
    );

    for (reference, footprint, x, rotation) in [
        ("C900", "RepairBack1657:C_0603_1608Metric", 50.0, 90.0),
        ("Q900", "RepairBack1657:TO-92_HandSolder", 70.0, 37.0),
    ] {
        let placed = tool_body(&mcp.tool(
            "place_component",
            json!({
                "board": board,
                "footprint": footprint,
                "reference": reference,
                "x": x,
                "y": 60.0,
                "rotation": rotation,
                "layer": "B.Cu"
            }),
        ));
        assert_eq!(placed["layer"], "B.Cu", "{reference}: {placed}");
    }

    // Seed real net, pad lock, and footprint lock on C900 before capturing baselines.
    let net_sig = ipc
        .get_nets_in(document.clone())
        .unwrap()
        .into_iter()
        .find(|net| net.name == "SIG1")
        .expect("live_ipc.kicad_pcb defines SIG1");
    let mut c900_base = live_footprint(&ipc, &board, "C900");
    c900_base.locked = LockedState::LsLocked as i32;
    for item in &mut c900_base.definition.as_mut().unwrap().items {
        if !copperpour_ipc::builders::any_is(item, "kiapi.board.types.Pad") {
            continue;
        }
        let mut pad = Pad::decode(item.value.as_slice()).unwrap();
        if pad.number == "1" {
            pad.net = Some(copperpour_ipc::builders::net(
                &net_sig.name,
                net_sig.netcode,
            ));
        } else if pad.number == "2" {
            pad.locked = LockedState::LsLocked as i32;
        }
        *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
    }
    ipc.run_commit("Seed C900 net and locks", |client| {
        client.update_items_in(
            document.clone(),
            vec![copperpour_ipc::builders::pack_any(
                &c900_base,
                "kiapi.board.types.FootprintInstance",
            )],
        )
    })
    .unwrap();

    let clean_c900 = live_footprint(&ipc, &board, "C900");
    let clean_q900 = live_footprint(&ipc, &board, "Q900");
    assert_eq!(clean_c900.layer, BoardLayer::BlBCu as i32);
    assert_eq!(clean_c900.locked, LockedState::LsLocked as i32);
    assert_eq!(clean_q900.layer, BoardLayer::BlBCu as i32);

    // Inject issue #244 corruption into both C900 and Q900.
    let corrupt = |clean: &kiapi::board::types::FootprintInstance| {
        let mut fp = clean.clone();
        let def = fp.definition.as_mut().unwrap();
        let shape_idx = def
            .items
            .iter()
            .position(|item| {
                copperpour_ipc::builders::any_is(item, "kiapi.board.types.BoardGraphicShape")
            })
            .expect("footprint has drawing shapes");
        def.items.remove(shape_idx);
        def.items.push(copperpour_ipc::builders::pack_any(
            &Pad {
                number: String::new(),
                pad_stack: Some(kiapi::board::types::PadStack {
                    copper_layers: vec![],
                    ..Default::default()
                }),
                ..Default::default()
            },
            "kiapi.board.types.Pad",
        ));
        copperpour_ipc::builders::pack_any(&fp, "kiapi.board.types.FootprintInstance")
    };
    ipc.run_commit("Inject #244 corruption into C900 and Q900", |client| {
        client.update_items_in(
            document.clone(),
            vec![corrupt(&clean_c900), corrupt(&clean_q900)],
        )
    })
    .unwrap();

    let dry_run = tool_body(&mcp.tool(
        "repair_corrupted_footprints",
        json!({ "board": board, "references": ["C900", "Q900"], "dry_run": true }),
    ));
    assert_eq!(dry_run["status"], "ready", "{dry_run}");
    assert_eq!(dry_run["candidate_count"], 2, "{dry_run}");
    let rev = dry_run["plan_revision"].as_str().unwrap();
    let applied = tool_body(&mcp.tool(
        "repair_corrupted_footprints",
        json!({
            "board": board,
            "references": ["C900", "Q900"],
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    ));
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(applied["repaired_count"], 2, "{applied}");

    let extract_pads = |fp: &kiapi::board::types::FootprintInstance| {
        let mut pads: Vec<Pad> = fp
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .collect();
        pads.sort_by(|a, b| a.number.cmp(&b.number));
        pads
    };
    let normalized_shapes =
        |fp: &kiapi::board::types::FootprintInstance| -> Vec<BoardGraphicShape> {
            fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| {
                copperpour_ipc::builders::any_is(child, "kiapi.board.types.BoardGraphicShape")
            })
            .map(|child| {
                let mut shape = BoardGraphicShape::decode(child.value.as_slice()).unwrap();
                shape.id = None;
                shape.parent = None;
                shape.net = None;
                shape.locked = LockedState::LsUnlocked as i32;
                if let Some(graphic) = shape.shape.as_mut() {
                    if let Some(stroke) = graphic
                        .attributes
                        .as_mut()
                        .and_then(|attrs| attrs.stroke.as_mut())
                    {
                        if matches!(
                            stroke.style(),
                            kiapi::common::types::StrokeLineStyle::SlsUnknown
                                | kiapi::common::types::StrokeLineStyle::SlsDefault
                                | kiapi::common::types::StrokeLineStyle::SlsSolid
                        ) {
                            stroke.style = kiapi::common::types::StrokeLineStyle::SlsSolid as i32;
                        }
                        stroke.color = None;
                    }
                    if let Some(kiapi::common::types::graphic_shape::Geometry::Rectangle(rect)) =
                        graphic.geometry.as_mut()
                        && rect
                            .corner_radius
                            .as_ref()
                            .is_some_and(|radius| radius.value_nm == 0)
                    {
                        rect.corner_radius = None;
                    }
                }
                shape
            })
            .collect()
        };
    let shape_summary = |fp: &kiapi::board::types::FootprintInstance| {
        let mut shapes: Vec<(i32, Vec<u8>)> = normalized_shapes(fp)
            .into_iter()
            .map(|shape| (shape.layer, shape.encode_to_vec()))
            .collect();
        shapes.sort();
        shapes
    };
    let shape_key = |shape: &BoardGraphicShape| {
        use kiapi::common::types::graphic_shape::Geometry;
        let pt = |p: Option<kiapi::common::types::Vector2>| p.map(|v| (v.x_nm, v.y_nm));
        let geom = shape.shape.as_ref().and_then(|s| s.geometry.as_ref());
        match geom {
            Some(Geometry::Segment(seg)) => (shape.layer, 1u8, pt(seg.start), pt(seg.end)),
            Some(Geometry::Arc(arc)) => (shape.layer, 2u8, pt(arc.start), pt(arc.end)),
            Some(Geometry::Rectangle(rect)) => {
                (shape.layer, 3u8, pt(rect.top_left), pt(rect.bottom_right))
            }
            Some(Geometry::Circle(circle)) => {
                (shape.layer, 4u8, pt(circle.center), pt(circle.radius_point))
            }
            _ => (shape.layer, 9u8, None, None),
        }
    };
    let board_texts = |fp: &kiapi::board::types::FootprintInstance| -> Vec<BoardText> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| copperpour_ipc::builders::any_is(child, "kiapi.board.types.BoardText"))
            .map(|child| BoardText::decode(child.value.as_slice()).unwrap())
            .collect()
    };
    let models = |fp: &kiapi::board::types::FootprintInstance| -> Vec<Footprint3DModel> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| {
                copperpour_ipc::builders::any_is(child, "kiapi.board.types.Footprint3DModel")
            })
            .map(|child| Footprint3DModel::decode(child.value.as_slice()).unwrap())
            .collect()
    };

    for (reference, clean, arc_mid_tol_nm) in [
        ("C900", &clean_c900, 0),
        // KiCad's 3-point circumcircle GetArcMid() quantization differs by up to
        // 31 nm between place_component (-37°) + FlipItems and single-step
        // mirroring at 37° on live KiCad 10.0.9; lines, arc endpoints, pads, and
        // C900 remain exact (0 nm).
        ("Q900", &clean_q900, 50),
    ] {
        let repaired = live_footprint(&ipc, &board, reference);
        assert_eq!(repaired.id, clean.id, "{reference} KIID");
        assert_eq!(
            repaired.layer,
            BoardLayer::BlBCu as i32,
            "{reference} layer"
        );
        assert_eq!(repaired.locked, clean.locked, "{reference} lock");
        assert!(
            (repaired.orientation.unwrap_or_default().value_degrees
                - clean.orientation.unwrap_or_default().value_degrees)
                .abs()
                < 1e-6,
            "{reference} orientation"
        );
        let clean_pads = extract_pads(clean);
        let repaired_pads = extract_pads(&repaired);
        assert_eq!(
            repaired_pads.len(),
            clean_pads.len(),
            "{reference} pad count"
        );
        for (cp, rp) in clean_pads.iter().zip(&repaired_pads) {
            assert_eq!(rp.number, cp.number);
            assert_eq!(rp.id, cp.id, "{reference} pad {} KIID", cp.number);
            assert_eq!(rp.net, cp.net, "{reference} pad {} net", cp.number);
            assert_eq!(rp.locked, cp.locked, "{reference} pad {} lock", cp.number);
            assert_eq!(
                rp.position, cp.position,
                "{reference} pad {} pos",
                cp.number
            );
            let cs = cp.pad_stack.as_ref().unwrap();
            let rs = rp.pad_stack.as_ref().unwrap();
            let mut cl = cs.layers.clone();
            let mut rl = rs.layers.clone();
            cl.sort_unstable();
            rl.sort_unstable();
            assert_eq!(rl, cl, "{reference} pad {} layers", cp.number);
            assert_eq!(rs.angle, cs.angle, "{reference} pad {} angle", cp.number);
            let c_off = cs.copper_layers.first().and_then(|l| l.offset);
            let r_off = rs.copper_layers.first().and_then(|l| l.offset);
            assert_eq!(r_off, c_off, "{reference} pad {} offset", cp.number);
        }
        if arc_mid_tol_nm == 0 {
            assert_eq!(
                shape_summary(&repaired),
                shape_summary(clean),
                "{reference} shapes"
            );
        } else {
            let mut repaired_shapes = normalized_shapes(&repaired);
            let mut clean_shapes = normalized_shapes(clean);
            repaired_shapes.sort_by_key(shape_key);
            clean_shapes.sort_by_key(shape_key);
            assert_eq!(
                repaired_shapes.len(),
                clean_shapes.len(),
                "{reference} shape count"
            );
            for (idx, (rs, cs)) in repaired_shapes.iter().zip(&clean_shapes).enumerate() {
                assert_eq!(rs.layer, cs.layer, "{reference} shape[{idx}] layer");
                let rg = rs.shape.as_ref().unwrap();
                let cg = cs.shape.as_ref().unwrap();
                assert_eq!(
                    rg.attributes, cg.attributes,
                    "{reference} shape[{idx}] attributes"
                );
                if let (
                    Some(kiapi::common::types::graphic_shape::Geometry::Arc(ra)),
                    Some(kiapi::common::types::graphic_shape::Geometry::Arc(ca)),
                ) = (&rg.geometry, &cg.geometry)
                {
                    assert_eq!(ra.start, ca.start, "{reference} arc[{idx}] start");
                    assert_eq!(ra.end, ca.end, "{reference} arc[{idx}] end");
                    let rm = ra.mid.unwrap();
                    let cm = ca.mid.unwrap();
                    assert!(
                        (rm.x_nm - cm.x_nm).abs() <= arc_mid_tol_nm
                            && (rm.y_nm - cm.y_nm).abs() <= arc_mid_tol_nm,
                        "{reference} arc[{idx}] mid: repaired={rm:?} clean={cm:?} tol={arc_mid_tol_nm}"
                    );
                } else {
                    assert_eq!(
                        rg.geometry, cg.geometry,
                        "{reference} shape[{idx}] geometry"
                    );
                }
            }
        }
        assert_eq!(
            repaired.reference_field, clean.reference_field,
            "{reference} ref"
        );
        assert_eq!(repaired.value_field, clean.value_field, "{reference} value");
        let clean_texts = board_texts(clean);
        assert!(!clean_texts.is_empty(), "{reference} baseline BoardText");
        assert_eq!(board_texts(&repaired), clean_texts, "{reference} BoardText");
        let clean_models = models(clean);
        assert!(!clean_models.is_empty(), "{reference} baseline 3D model");
        assert_eq!(models(&repaired), clean_models, "{reference} 3D model");
    }

    let followup = tool_body(&mcp.tool(
        "repair_corrupted_footprints",
        json!({ "board": board, "references": ["C900", "Q900"], "dry_run": true }),
    ));
    assert_eq!(followup["status"], "noop", "{followup}");
}
/// `set_routing_net` (#95 Scope C) against a running KiCad PCB Editor on
/// `pcb_item_transform_kicad10.kicad_pcb`: re-nets a track, an arc and a via
/// onto `GND` in one commit, verifies independent IPC read-back and preserved
/// geometry, checks no-op re-apply, locked refusal vs `include_locked: true`,
/// unknown target net refusal, and stale `expected_plan_revision`.
#[test]
#[ignore = "requires a running KiCad GUI with the disposable pcb_item_transform_kicad10 board open"]
fn set_routing_net_round_trips_through_live_kicad() {
    let board = test_env("LIVE_KICAD_BOARD")
        .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board");
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let ready = (0..100).any(|_| {
        if ipc.ping().unwrap_or(false) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
        false
    });
    assert!(ready, "KiCad IPC socket never became ready");
    let document = ipc.find_open_board(std::path::Path::new(&board)).unwrap();

    const FLAT_TRACK: &str = "a6c9d48a-4c63-4c0f-96ca-d2807e6fd2e1";
    const FLAT_VIA: &str = "435ec50a-230b-4d28-a3b7-ef795459dbd2";
    const ARCS_ARC: &str = "c8b9d2dd-6289-4df1-bab0-94a851fc7e92";
    const LOCKED_TRACK: &str = "fa2fb718-b36f-407e-9eae-59091f3dd1c2";
    const LOCKED_VIA: &str = "75d7c08f-94f1-4131-b32f-152135278086";

    let read_nets_and_locks = |ids: &[&str]| -> std::collections::BTreeMap<String, (String, i32)> {
        let wanted: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        ipc.get_items_by_id_in(document.clone(), &wanted)
            .unwrap()
            .into_iter()
            .map(|any| {
                let kind = any.type_url.rsplit('.').next().unwrap_or("");
                match kind {
                    "Track" => {
                        let t = kiapi::board::types::Track::decode(any.value.as_slice()).unwrap();
                        (
                            t.id.unwrap().value,
                            (t.net.map(|n| n.name).unwrap_or_default(), t.locked),
                        )
                    }
                    "Arc" => {
                        let a = kiapi::board::types::Arc::decode(any.value.as_slice()).unwrap();
                        (
                            a.id.unwrap().value,
                            (a.net.map(|n| n.name).unwrap_or_default(), a.locked),
                        )
                    }
                    "Via" => {
                        let v = kiapi::board::types::Via::decode(any.value.as_slice()).unwrap();
                        (
                            v.id.unwrap().value,
                            (v.net.map(|n| n.name).unwrap_or_default(), v.locked),
                        )
                    }
                    other => panic!("unexpected routing type {other}"),
                }
            })
            .collect()
    };

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({"name": "pcb_copper"}));

    // Unknown net refused before writing.
    let unknown = mcp.request(
        "tools/call",
        json!({"name": "set_routing_net", "arguments": {
            "board": board, "net": "NO_SUCH_NET_95", "uuids": [FLAT_TRACK]
        }}),
    );
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    assert_eq!(
        tool_body(&unknown["result"])["error"]["kind"],
        "invalid_argument"
    );

    // Locked items refused without include_locked: true.
    let locked_refusal = mcp.request(
        "tools/call",
        json!({"name": "set_routing_net", "arguments": {
            "board": board, "net": "GND", "nets": ["LOCKED_GROUP"]
        }}),
    );
    assert_eq!(
        locked_refusal["result"]["isError"], true,
        "{locked_refusal}"
    );
    assert_eq!(
        tool_body(&locked_refusal["result"])["error"]["kind"],
        "plan_blocked"
    );

    // Dry run a mixed track + arc + via batch onto GND: nothing written yet.
    let plan = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "uuids": [FLAT_TRACK, FLAT_VIA, ARCS_ARC]
        }),
    ));
    assert_eq!(plan["dry_run"], true, "{plan}");
    assert_eq!(plan["changed_count"], 3, "{plan}");
    assert_eq!(plan["changed"], json!({"arc": 1, "track": 1, "via": 1}));
    let before = read_nets_and_locks(&[FLAT_TRACK, FLAT_VIA, ARCS_ARC]);
    assert_eq!(before[FLAT_TRACK].0, "FLAT");
    assert_eq!(before[FLAT_VIA].0, "FLAT");
    assert_eq!(before[ARCS_ARC].0, "ARCS");

    // Apply in one commit and verify independent IPC read-back.
    let rev = plan["plan_revision"].as_str().unwrap().to_string();
    let applied = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "uuids": [FLAT_TRACK, FLAT_VIA, ARCS_ARC],
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    ));
    assert_eq!(applied["dry_run"], false, "{applied}");
    assert_eq!(applied["net"], "GND", "{applied}");
    assert_eq!(applied["changed_count"], 3, "{applied}");
    assert_eq!(applied["source"], "ipc_readback", "{applied}");
    assert_eq!(applied["refill_required_before_drc"], true, "{applied}");
    assert_eq!(applied["outcome"]["status"], "complete", "{applied}");
    let after = read_nets_and_locks(&[FLAT_TRACK, FLAT_VIA, ARCS_ARC]);
    for id in [FLAT_TRACK, FLAT_VIA, ARCS_ARC] {
        assert_eq!(after[id].0, "GND", "item {id} was not re-netted on KiCad");
        assert_eq!(after[id].1, before[id].1, "lock state changed for {id}");
    }

    // Reusing the old revision is refused as stale_target.
    let stale = mcp.request(
        "tools/call",
        json!({"name": "set_routing_net", "arguments": {
            "board": board,
            "net": "GND",
            "uuids": [FLAT_TRACK, FLAT_VIA, ARCS_ARC],
            "dry_run": false,
            "expected_plan_revision": rev
        }}),
    );
    assert_eq!(stale["result"]["isError"], true, "{stale}");
    assert_eq!(tool_body(&stale["result"])["error"]["kind"], "stale_target");

    // Re-running on items already on GND is a no-op with unchanged: true.
    let noop_plan = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "uuids": [FLAT_TRACK, FLAT_VIA, ARCS_ARC]
        }),
    ));
    assert_eq!(noop_plan["changed_count"], 0, "{noop_plan}");
    assert_eq!(noop_plan["already_on_net_count"], 3, "{noop_plan}");
    let noop_apply = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "uuids": [FLAT_TRACK, FLAT_VIA, ARCS_ARC],
            "dry_run": false,
            "expected_plan_revision": noop_plan["plan_revision"]
        }),
    ));
    assert_eq!(noop_apply["unchanged"], true, "{noop_apply}");

    // Re-netting locked routing with include_locked: true preserves lock state.
    let locked_plan = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "nets": ["LOCKED_GROUP"],
            "include_locked": true
        }),
    ));
    assert_eq!(locked_plan["changed_count"], 2, "{locked_plan}");
    assert_eq!(locked_plan["locked_changed_count"], 2, "{locked_plan}");
    let locked_applied = tool_body(&mcp.tool(
        "set_routing_net",
        json!({
            "board": board,
            "net": "GND",
            "nets": ["LOCKED_GROUP"],
            "include_locked": true,
            "dry_run": false,
            "expected_plan_revision": locked_plan["plan_revision"]
        }),
    ));
    assert_eq!(
        locked_applied["outcome"]["status"], "complete",
        "{locked_applied}"
    );
    let locked_after = read_nets_and_locks(&[LOCKED_TRACK, LOCKED_VIA]);
    let locked_state = kiapi::common::types::LockedState::LsLocked as i32;
    for id in [LOCKED_TRACK, LOCKED_VIA] {
        assert_eq!(locked_after[id].0, "GND", "locked item {id} not re-netted");
        assert_eq!(
            locked_after[id].1, locked_state,
            "locked item {id} lost lock state"
        );
    }
}

/// `expand_copper_layers` (#80) against a running KiCad PCB Editor: two copper
/// layers become four with everything on the board unchanged, a GND zone fills
/// on `In1.Cu`, and the saved board passes DRC and reloads with both.
#[test]
#[ignore = "requires a running KiCad GUI with a disposable live_ipc.kicad_pcb open"]
fn expand_copper_layers_keeps_content_and_survives_a_reload() {
    use kiapi::board::types::{BoardLayer, Zone};
    let board = test_env("LIVE_KICAD_BOARD")
        .expect("COPPERPOUR_LIVE_KICAD_BOARD must name the disposable open board");
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let open_document = || {
        for _ in 0..100 {
            if let Ok(document) = ipc.find_open_board(std::path::Path::new(&board)) {
                return document;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("KiCad did not open {board}");
    };
    let document = open_document();
    println!("KiCad {}", ipc.get_kicad_version().unwrap().full_version);

    // Everything but the layer table, as KiCad writes it: the stackup in `setup` included.
    let content = || -> Vec<SexpNode> {
        let text = ipc.save_document_to_string_in(document.clone()).unwrap();
        parse_sexp(&text)
            .unwrap()
            .children()
            .unwrap()
            .iter()
            .filter(|node| node.head() != Some("layers"))
            .cloned()
            .collect()
    };
    let in1_fill_points = || -> usize {
        ipc.get_items_in(
            document.clone(),
            kiapi::common::types::KiCadObjectType::KotPcbZone,
        )
        .unwrap()
        .iter()
        .filter_map(|item| Zone::decode(item.value.as_slice()).ok())
        .flat_map(|zone| zone.filled_polygons)
        .filter(|fill| fill.layer == BoardLayer::BlIn1Cu as i32)
        .flat_map(|fill| fill.shapes.unwrap_or_default().polygons)
        .map(|polygon| polygon.outline.unwrap_or_default().nodes.len())
        .sum()
    };

    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_zones", "pcb_routing", "pcb_copper", "verification"] {
        mcp.tool("load_toolset", json!({"name": toolset}));
    }
    // A through via on the GND track, for the inner zone to connect to.
    mcp.tool(
        "add_via",
        json!({"board": board, "net_name": "GND", "x": 145.0, "y": 105.0}),
    );
    let before = content();
    let enabled = ipc.get_enabled_layers_in(document.clone()).unwrap();
    assert_eq!(enabled.copper_layer_count, 2);

    let request = |expected: u32, dry_run: bool| {
        json!({"board": board, "copper_layer_count": 4,
            "expected_copper_layer_count": expected, "dry_run": dry_run})
    };
    let plan = tool_body(&mcp.tool("expand_copper_layers", request(2, true)));
    assert_eq!(plan["added_layers"], json!(["In1.Cu", "In2.Cu"]), "{plan}");
    let unchanged = ipc.get_enabled_layers_in(document.clone()).unwrap();
    assert_eq!(unchanged.copper_layer_count, 2, "the dry run added layers");

    let done = tool_body(&mcp.tool("expand_copper_layers", request(2, false)));
    assert_eq!(done["copper_layer_count"], 4, "{done}");
    assert_eq!(done["added_layers"], json!(["In1.Cu", "In2.Cu"]), "{done}");
    let expanded = ipc.get_enabled_layers_in(document.clone()).unwrap();
    assert_eq!(expanded.copper_layer_count, 4);
    for layer in &enabled.layers {
        assert!(
            expanded.layers.iter().any(|kept| kept.id == layer.id),
            "{} was disabled",
            layer.name
        );
    }
    assert_eq!(content(), before, "the expansion changed board content");

    let stale = mcp.request(
        "tools/call",
        json!({"name": "expand_copper_layers", "arguments": request(2, false)}),
    );
    assert_eq!(
        tool_body(&stale["result"])["error"]["kind"],
        "stale_target",
        "{stale}"
    );

    let zone = tool_body(&mcp.tool(
        "add_zone",
        json!({"board": board, "net_name": "GND", "layer": "In1.Cu", "points": [
            {"x": 130.0, "y": 95.0}, {"x": 160.0, "y": 95.0},
            {"x": 160.0, "y": 115.0}, {"x": 130.0, "y": 115.0}]}),
    ));
    assert_eq!(zone["source"], "ipc", "{zone}");
    // Refills, saves and checks the saved file with kicad-cli.
    let drc = tool_body(&mcp.tool(
        "run_drc",
        json!({"board": board, "sync_live_board": true, "refill_zones": true}),
    ));
    println!("DRC: {drc}");
    assert_eq!(drc["errors"], 0, "{drc}");
    assert!(in1_fill_points() > 4, "the In1.Cu zone has no fill");

    let saved = std::fs::read_to_string(&board).unwrap();
    assert!(
        saved.contains("\"In2.Cu\" signal"),
        "the layers were not saved"
    );

    // Discard the editor's board and load the saved file.
    kicad_command(
        &socket,
        &kiapi::common::commands::RevertDocument {
            document: Some(document.clone()),
        },
        "kiapi.common.commands.RevertDocument",
    );

    open_document();
    let reloaded = ipc.get_enabled_layers_in(document.clone()).unwrap();
    assert_eq!(reloaded.copper_layer_count, 4);
    assert!(in1_fill_points() > 4, "the reloaded zone has no fill");
    let kept = content();
    for node in &before {
        assert!(kept.contains(node), "lost after save and reload: {node:?}");
    }
}

/// `cells` separate runs of `SIG1` copper on `live_ipc.kicad_pcb`, clear of its
/// other copper: a track to a via and two more on the back, 4 items each.
fn copper_batch(board: &std::path::Path, cells: usize) -> Value {
    let point = |x: f64, y: f64| json!({ "x": x, "y": y });
    let (mut tracks, mut vias) = (Vec::new(), Vec::new());
    for cell in 0..cells {
        let (x, y) = (
            60.0 + (cell % 25) as f64 * 3.0,
            82.0 + (cell / 25) as f64 * 2.0,
        );
        for (start, end, layer) in [
            (point(x, y), point(x + 1.0, y), "F.Cu"),
            (point(x + 1.0, y), point(x + 1.0, y + 1.0), "B.Cu"),
            (point(x + 1.0, y + 1.0), point(x + 2.0, y + 1.0), "B.Cu"),
        ] {
            tracks.push(json!({
                "start": start, "end": end, "width": 0.25, "layer": layer, "net": "SIG1"
            }));
        }
        vias.push(json!({
            "position": point(x + 1.0, y), "size": 0.6, "drill": 0.3, "net": "SIG1"
        }));
    }
    json!({ "board": board, "tracks": tracks, "vias": vias, "dry_run": true })
}

/// Press Undo once; the board must read back as `before`.
fn undo_to(socket: &str, before: &str, text: impl Fn() -> String) {
    let undo = kicad_command(
        socket,
        &kiapi::common::commands::RunAction {
            action: "common.Interactive.undo".into(),
        },
        "kiapi.common.commands.RunAction",
    );
    let undo =
        kiapi::common::commands::RunActionResponse::decode(undo.message.unwrap().value.as_slice())
            .unwrap();
    assert_eq!(
        undo.status,
        kiapi::common::commands::RunActionStatus::RasOk as i32
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while text() != before {
        assert!(
            std::time::Instant::now() < deadline,
            "one Undo did not restore the board's exact text"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A router's whole result goes in as one `apply_copper` batch. On an unedited
/// board KiCad writes the same text twice; the batch is created and read back
/// within the IPC time limit, and one Undo restores that text exactly. The dry
/// run's DRC finds the plan's net open, each run being joined to nothing.
#[test]
#[ignore = "requires a running KiCad GUI with a disposable live_ipc.kicad_pcb open"]
fn a_whole_routing_result_applies_and_undoes_as_one_step() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD").expect("COPPERPOUR_LIVE_KICAD_BOARD is required"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let document = ipc.find_open_board(&board).unwrap();
    let text = || ipc.save_document_to_string_in(document.clone()).unwrap();
    let before = text();
    assert_eq!(before, text(), "an unedited board read back differently");

    let mut mcp = McpProcess::spawn(&socket);
    mcp.tool("load_toolset", json!({ "name": "pcb_copper" }));
    // KiCad records at most 499 missing connections, so the larger count is
    // not the whole of it.
    for (cells, unconnected, complete) in [(175_usize, 175, true), (500, 499, false)] {
        let items = cells * 4;
        let mut batch = copper_batch(&board, cells);
        batch["drc"] = json!(true);
        let started = std::time::Instant::now();
        let dry_run = tool_body(&mcp.tool("apply_copper", batch.clone()));
        let checked = started.elapsed();
        let drc = &dry_run["drc"];
        assert_eq!(
            drc["open_nets"],
            json!([{ "net": "SIG1", "unconnected_count": unconnected }]),
            "{drc:#}"
        );
        assert_eq!(drc["open_nets_complete"], complete, "{drc:#}");

        batch.as_object_mut().unwrap().remove("drc");
        batch["dry_run"] = json!(false);
        batch["expected_plan_revision"] = dry_run["plan_revision"].clone();
        let started = std::time::Instant::now();
        let applied = tool_body(&mcp.tool("apply_copper", batch));
        let applying = started.elapsed();
        assert_eq!(applied["track_count"], cells * 3);
        assert_eq!(applied["via_count"], cells);
        assert_ne!(text(), before, "the batch is not on the board");

        undo_to(&socket, &before, text);
        eprintln!(
            "LIVE PASS: {items} items: dry run with DRC {checked:.1?}, apply {applying:.1?}, \
             one Undo restored the board"
        );
    }
}

/// A board routed outside KiCad goes in as one step: the new copper of the file
/// is planned, applied by its revision and undone, and a plan made before the
/// board changed is refused.
#[test]
#[ignore = "requires a running KiCad GUI with a disposable live_ipc.kicad_pcb open"]
fn a_board_routed_elsewhere_is_imported_and_undone_as_one_step() {
    let board = std::path::PathBuf::from(
        test_env("LIVE_KICAD_BOARD").expect("COPPERPOUR_LIVE_KICAD_BOARD is required"),
    );
    let socket = std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required");
    let ipc = KiCadIpcClient::new(&socket);
    let document = ipc.find_open_board(&board).unwrap();
    let text = || ipc.save_document_to_string_in(document.clone()).unwrap();
    let before = text();
    let dir = tempfile::tempdir().unwrap();
    let routed = dir.path().join("routed.kicad_pcb");
    // KiCad's own text, as it saves it: the fixture is in KiCad 9's format.
    let kept = before.trim_end().strip_suffix(')').unwrap();
    std::fs::write(
        &routed,
        format!(
            "{kept}\t(segment (start 60 82) (end 61 82) (width 0.25) (layer \"F.Cu\") (net \"SIG1\"))\n\
             \t(via (at 61 82) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net \"SIG1\"))\n)\n"
        ),
    )
    .unwrap();

    let mut mcp = McpProcess::spawn(&socket);
    for toolset in ["pcb_copper", "autorouting"] {
        mcp.tool("load_toolset", json!({ "name": toolset }));
    }
    let import = json!({ "board": board, "routed_board_path": routed });
    let plan = tool_body(&mcp.tool("plan_routed_board_import", import));
    assert_eq!(plan["track_count"], 1, "{plan:#}");
    assert_eq!(plan["via_count"], 1, "{plan:#}");
    assert_eq!(plan["drc"]["new_error_count"], 0, "{plan:#}");
    assert_eq!(plan["nets"][0]["status"], "open", "{plan:#}");
    assert_eq!(text(), before, "the plan changed the board");

    let apply = json!({
        "board": board, "dry_run": false, "expected_plan_revision": plan["plan_revision"]
    });
    let applied = tool_body(&mcp.tool("apply_copper", apply.clone()));
    assert_eq!(applied["track_count"], 1, "{applied:#}");
    assert_ne!(text(), before, "the copper is not on the board");
    let stale = mcp.request(
        "tools/call",
        json!({ "name": "apply_copper", "arguments": apply }),
    );
    assert_eq!(
        tool_body(&stale["result"])["error"]["kind"],
        "stale_target",
        "{stale}"
    );
    undo_to(&socket, &before, text);
}
