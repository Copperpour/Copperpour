use super::mounting_hole_tests::result_text;
use super::*;
use crate::tools::pcb_board::board_mock::ctx_talking_to;
use crate::tools::ServerConfig;
use std::sync::Arc;

/// Saved by KiCad 10.0.5; see `specctra_two_resistors.README.md`.
const BOARD: &str = include_str!("../../../../tests/fixtures/specctra_two_resistors.kicad_pcb");

/// The save that lands between a fallback's read and its write: the
/// page size KiCad's Page Settings dialog would change.
fn newer() -> String {
    BOARD.replacen("(paper \"A4\")", "(paper \"A3\")", 1)
}

const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
    <path d="M0 0 L100 0 L100 100 L0 100 Z" fill="black"/>
</svg>"##;

/// Every fallback this guard covers, with arguments that reach its write.
fn cases(dir: &Path, board: &Path) -> Vec<(&'static str, serde_json::Value)> {
    let svg = dir.join("logo.svg");
    std::fs::write(&svg, LOGO).unwrap();
    let board = board.display().to_string();
    vec![
        (
            "set_board_size",
            json!({"board": board, "width": 50.0, "height": 40.0}),
        ),
        (
            "add_layer",
            json!({"board": board, "layer_names": ["In1.Cu", "In2.Cu"]}),
        ),
        (
            "add_board_outline",
            json!({"board": board, "x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 10.0}),
        ),
        (
            "delete_graphics",
            json!({"board": board, "layer": "Edge.Cuts"}),
        ),
        (
            "add_board_text",
            json!({"board": board, "text": "REV B", "x": 5.0, "y": 5.0}),
        ),
        (
            "add_zone",
            json!({
                "board": board, "net_name": "GND", "layer": "F.Cu",
                "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
            }),
        ),
        (
            "import_svg_logo",
            json!({"board": board, "svg": svg.display().to_string(), "width_mm": 5.0}),
        ),
    ]
}

async fn call(tool: &str, args: &serde_json::Value) -> CallToolResult {
    let def = tools()
        .into_iter()
        .find(|def| def.name == tool)
        .expect("registered tool");
    (def.handler)(args, Arc::new(ctx_talking_to(String::new())))
        .await
        .unwrap_or_else(|error| panic!("{tool}: {error:#}"))
}

fn body(result: &CallToolResult) -> serde_json::Value {
    serde_json::from_str(&result_text(result)).unwrap()
}

fn assert_conflict(tool: &str, error: &serde_json::Value, board: &Path) {
    assert_eq!(error["kind"], "conflict", "{tool}: {error}");
    assert_eq!(
        error["paths"],
        json!([board.display().to_string()]),
        "{tool}: {error}"
    );
}

#[tokio::test]
async fn a_board_saved_between_read_and_write_is_refused_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    for (tool, args) in cases(dir.path(), &board) {
        std::fs::write(&board, BOARD).unwrap();
        crate::tools::write_hook::set(newer());
        let result = call(tool, &args).await;

        assert!(
            !crate::tools::write_hook::armed(),
            "{tool} bypassed the revision-checked write"
        );
        assert!(
            result.is_error,
            "{tool} reported success over a newer board"
        );
        assert_conflict(tool, &body(&result)["error"], &board);
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            newer(),
            "{tool} must leave the newer save byte for byte"
        );
    }
}

/// A readback that no longer holds the edit comes after the board was
/// replaced. That is not a refusal.
#[test]
fn a_readback_mismatch_is_an_uncertain_outcome() {
    let board = Path::new("/boards/board.kicad_pcb");
    let written = Err(SexpError::ReadbackMismatch {
        path: board.to_path_buf(),
    });
    let result = crate::tools::replace_outcome(board, "board", "add_board_text", written)
        .unwrap()
        .expect("an error result");
    let error = &body(&result)["error"];
    assert_eq!(error["kind"], "mutation_outcome_uncertain", "{error}");
    assert_eq!(error["operation"], "add_board_text", "{error}");
    assert_eq!(error["path"], "/boards/board.kicad_pcb", "{error}");

    let refused = crate::tools::replace_outcome(board, "board", "add_board_text", Ok(false))
        .unwrap()
        .expect("an error result");
    assert_conflict("add_board_text", &body(&refused)["error"], board);
    assert!(
        crate::tools::replace_outcome(board, "board", "add_board_text", Ok(true))
            .unwrap()
            .is_none()
    );
}

/// The top-level blocks a tool edits: `set_board_size` replaces the
/// Edge.Cuts lines, `delete_graphics` deletes them, and `add_layer`
/// extends the layer table.
fn edited_by(tool: &str, block: &str) -> bool {
    match tool {
        "set_board_size" | "delete_graphics" => {
            block.starts_with("(gr_line") && block.contains("\"Edge.Cuts\"")
        }
        "add_layer" => block.starts_with("(layers"),
        _ => false,
    }
}

#[tokio::test]
async fn an_unchanged_board_is_written_with_its_kicad_content_kept() {
    let blocks: Vec<&str> = find_direct_child_blocks(BOARD, "kicad_pcb")
        .into_iter()
        .map(|(start, end)| &BOARD[start..end])
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    for (tool, args) in cases(dir.path(), &board) {
        std::fs::write(&board, BOARD).unwrap();
        let result = call(tool, &args).await;
        assert!(!result.is_error, "{tool}: {:?}", result.content);
        // add_layer has no IPC path, so it reports no source.
        if tool != "add_layer" {
            assert_eq!(body(&result)["source"], "file", "{tool}");
        }

        let after = std::fs::read_to_string(&board).unwrap();
        assert_ne!(after, BOARD, "{tool} wrote nothing");
        let mut from = 0;
        for block in blocks.iter().filter(|block| !edited_by(tool, block)) {
            let at = after[from..]
                .find(block)
                .unwrap_or_else(|| panic!("{tool} lost or reordered:\n{block}"));
            from += at + block.len();
        }
    }
}

#[tokio::test]
async fn the_served_dispatch_reports_the_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");

    crate::tools::write_hook::set(newer());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 845,
            "method": "tools/call",
            "params": {
                "name": "add_board_text",
                "arguments": {
                    "board": board.display().to_string(),
                    "text": "REV B", "x": 5.0, "y": 5.0
                }
            }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_eq!(result["isError"], json!(true), "{result}");
    let text: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_conflict("add_board_text", &text["error"], &board);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), newer());
}

/// Sibling route (#318): `add_mounting_hole` with a resolved library
/// footprint carries its pad `zone_settings` (`ZcsFull` on
/// `MountingHole_2.2mm_M2_DIN965_Pad`).
#[tokio::test]
async fn add_mounting_hole_carries_library_pad_zone_settings() {
    use board_mock::{spawn_kicad_holding_items, ItemStore};
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::gen::kiapi::board::types::{FootprintInstance, Pad, ZoneConnectionStyle};
    use prost::Message;
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let pretty = dir.path().join("MountingHole.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(
        pretty.join("MountingHole_2.2mm_M2.kicad_mod"),
        include_str!("../../../../tests/fixtures/issue_300_mountinghole_m2_pad_kicad10.kicad_mod"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("fp-lib-table"),
        "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
    )
    .unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
    )
    .unwrap();

    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "add_mounting_hole",
                "arguments": {
                    "board": board.display().to_string(),
                    "x": 10.0,
                    "y": 10.0,
                    "drill_diameter": 2.2,
                    "reference": "H1"
                }
            }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    assert!(!result["isError"].as_bool().unwrap_or(false), "{result}");

    let fp = FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
    let pads: Vec<Pad> = fp
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Pad"))
        .map(|item| Pad::decode(item.value.as_slice()).unwrap())
        .collect();
    assert_eq!(pads.len(), 1);
    assert_eq!(
        pads[0]
            .pad_stack
            .as_ref()
            .and_then(|s| s.zone_settings.as_ref())
            .map(|z| z.zone_connection),
        Some(ZoneConnectionStyle::ZcsFull as i32)
    );
}

/// `add_mounting_hole` builds its library footprint as `place_component`
/// does, solder margins included. The file under the hole's name is each
/// of #667's four margin footprints in turn (`solder_margins_kicad10.README.md`):
/// what is checked is the margins, not a hole's pads.
#[tokio::test]
async fn add_mounting_hole_carries_library_solder_margins() {
    use crate::tools::library_footprint::test_margins::{
        expected_margins, placed_margins, SOLDER_MARGIN_FOOTPRINTS,
    };
    use board_mock::{spawn_kicad_holding_items, ItemStore};
    use copperpour_ipc::builders::{any_is, pack_any};
    use copperpour_ipc::gen::kiapi;
    use kiapi::board::types::FootprintInstance;
    use prost::Message;
    use std::sync::{Arc, Mutex};

    for (name, source, own, pad_9) in SOLDER_MARGIN_FOOTPRINTS {
        let dir = tempfile::tempdir().unwrap();
        let pretty = dir.path().join("MountingHole.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(pretty.join("MountingHole_2.2mm_M2.kicad_mod"), source).unwrap();
        std::fs::write(
            dir.path().join("fp-lib-table"),
            "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
        )
        .unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
        )
        .unwrap();

        let store = Arc::new(Mutex::new(ItemStore::default()));
        // Pad 9's heatsink property makes placement ask KiCad's version.
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            |command, _| {
                any_is(command, "kiapi.common.commands.GetVersion").then(|| {
                    pack_any(
                        &kiapi::common::commands::GetVersionResponse {
                            version: Some(kiapi::common::types::KiCadVersion {
                                major: 10,
                                minor: 0,
                                patch: 8,
                                full_version: "10.0.8".to_string(),
                            }),
                        },
                        "kiapi.common.commands.GetVersionResponse",
                    )
                })
            },
        );
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "add_mounting_hole",
                    "arguments": {
                        "board": board.display().to_string(),
                        "x": 10.0,
                        "y": 10.0,
                        "drill_diameter": 2.2,
                        "reference": "H1"
                    }
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert!(
            !result["isError"].as_bool().unwrap_or(false),
            "{name}: {result}"
        );

        let footprint =
            FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
        assert_eq!(
            placed_margins(&footprint),
            expected_margins(own, pad_9),
            "{name}"
        );
    }
}
