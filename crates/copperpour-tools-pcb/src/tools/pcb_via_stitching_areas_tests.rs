//! `list_via_stitching_areas` on the board KiCad 11.0.0-rc1 saved
//! (`via_stitching_kicad11.README.md`); the values are those its API gave.

use super::*;
use crate::test_support::{core_fixture, ok_json, served_tool};
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};

const FIXTURE: &str = "via_stitching_kicad11.kicad_pcb";

fn point(x: f64, y: f64) -> Value {
    json!({ "x": x, "y": y })
}

async fn list(args: Value, ipc: &str) -> Value {
    let ctx = ctx_talking_to(ipc.to_string());
    ok_json(&handle_list_via_stitching_areas(&args, &ctx).await.unwrap())
}

const NO_KICAD: &str = "ipc:///nonexistent/kicad.sock";

#[tokio::test]
async fn each_kind_of_area_is_listed_with_its_settings() {
    let args = json!({ "board": core_fixture(FIXTURE), "board_source": "saved" });
    let body = list(args, NO_KICAD).await;
    assert_eq!(body["count"], 3, "{body}");
    let area = |mode: &str, layout: Value| {
        let areas = body["areas"].as_array().unwrap();
        let mut found = areas
            .iter()
            .filter(|area| area["mode"] == mode && area["layout"] == layout);
        found.next().unwrap().clone()
    };
    let via = |size: f64, drill: f64| json!({ "size": size, "drill": drill, "start_layer": "F.Cu", "end_layer": "B.Cu" });
    assert_eq!(
        area("stitch", json!("staggered")),
        json!({
            "uuid": "27c36c42-3b37-4ad0-b0d6-6fe23f322d0e", "name": "Via Stitching",
            "locked": false, "net": "GND", "mode": "stitch", "layout": "staggered",
            "pitch": 2.5, "origin": point(0.5, 0.0), "seed": 0, "via": via(0.6, 0.3),
            "excluded_cells": [{ "column": 42, "row": 28 }], "excluded_positions": [],
            "points": [point(102.0, 66.0), point(112.0, 66.0), point(112.0, 77.0), point(102.0, 77.0)],
            "polygons": null, "via_count": 13,
        })
    );
    let poisson = area("stitch", json!("poisson"));
    assert_eq!(
        poisson["excluded_positions"],
        json!([point(123.75515, 70.385622)])
    );
    assert_eq!(poisson["via"], via(0.8, 0.4));
    assert_eq!(poisson["seed"], 7);
    let guard = area("guard", Value::Null);
    assert_eq!(guard["guarded_net"], "SIG");
    assert_eq!(
        (&guard["locked"], &guard["via_count"]),
        (&json!(true), &json!(20))
    );
}

#[tokio::test]
async fn the_vias_are_given_on_request() {
    let board = core_fixture(FIXTURE);
    let args = json!({ "board": board, "board_source": "saved", "include_vias": true });
    for area in list(args, NO_KICAD).await["areas"].as_array().unwrap() {
        let vias = area["via_uuids"].as_array().unwrap();
        assert_eq!(area["via_count"], vias.len(), "{area}");
    }
}

/// The open board's areas are KiCad's, not those of the file on disk.
#[tokio::test]
async fn the_areas_of_the_open_board_are_read_from_kicad() {
    use copperpour_ipc::proto::kiapi::common::commands::SavedDocumentResponse;
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    let kicad = spawn_kicad_holding_board(&board, |command| {
        let saved = SavedDocumentResponse {
            document: None,
            contents: std::fs::read_to_string(core_fixture(FIXTURE)).unwrap(),
        };
        let reply = "kiapi.common.commands.SavedDocumentResponse";
        let asked = command.type_url.ends_with("SaveDocumentToString");
        asked.then(|| copperpour_ipc::builders::pack_any(&saved, reply))
    });
    let body = list(json!({ "board": board }), kicad.address()).await;
    assert_eq!(body["count"], 3, "{body}");
    assert_eq!(body["sources"]["areas"], board_source::FROM_IPC, "{body}");
}

/// Text that is no board fails the call; it is not a board without areas.
#[tokio::test]
async fn a_file_that_is_no_board_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(not_a_board)").unwrap();
    let args = json!({ "board": board, "board_source": "saved" });
    let (is_error, body, _) = served_tool("list_via_stitching_areas", args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), "(not_a_board)");
}
