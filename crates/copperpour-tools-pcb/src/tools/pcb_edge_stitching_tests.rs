use super::*;

use crate::tools::ServerConfig;

const UNREACHABLE_IPC: &str = "ipc:///nonexistent-copperpour-edge-stitching-test.sock";

async fn served(arguments: Value) -> (bool, Value) {
    let handler = crate::test_handler(ServerConfig {
        ipc_address: UNREACHABLE_IPC.into(),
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
            "params": { "name": "plan_edge_stitching", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == json!(true),
        serde_json::from_str(text).unwrap(),
    )
}

const FIXTURE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/edge_stitching_kicad10.kicad_pcb");

/// A fence of two loops, one of them with a single position (its README).
const TWO_LOBES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/edge_stitching_two_lobes_kicad10.kicad_pcb"
);

/// The two-lobe board without the via in its small lobe, so that the small
/// lobe's one position gets a planned via.
fn two_lobes_with_an_empty_small_lobe() -> String {
    let text = lf(TWO_LOBES);
    let start = text
        .find("\t(via\n\t\t(at 142.7 64.25)")
        .expect("the small lobe's via");
    let end = start + text[start..].find("\n\t)\n").expect("its end") + "\n\t)\n".len();
    format!("{}{}", &text[..start], &text[end..])
}

/// Each board the replanning tests run on, named.
fn boards() -> Vec<(&'static str, String)> {
    vec![
        ("one loop", FIXTURE.to_string()),
        ("two lobes", TWO_LOBES.to_string()),
        (
            "two lobes, small lobe empty",
            two_lobes_with_an_empty_small_lobe(),
        ),
    ]
}

fn board_in_temp_dir(text: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("edge_stitching.kicad_pcb", text)
}

fn point(value: &Value) -> P {
    (value["x"].as_f64().unwrap(), value["y"].as_f64().unwrap())
}

/// The fixture's fence for `spacing_mm` 5, with `extra` arguments.
async fn fence(text: &str, extra: Value) -> (tempfile::TempDir, PathBuf, Value) {
    let (dir, board) = board_in_temp_dir(text);
    let mut arguments = json!({ "board": board, "board_source": "saved", "spacing_mm": 5.0 });
    for (k, v) in extra.as_object().unwrap() {
        arguments[k] = v.clone();
    }
    let (is_error, body) = served(arguments).await;
    assert!(!is_error, "{body:#}");
    (dir, board, body)
}

fn indices(body: &Value, key: &str) -> Vec<u64> {
    body[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["index"].as_u64().unwrap())
        .collect()
}

/// The fixture with LF line ends. KiCad on Windows saved it with CRLF and
/// its bytes stay as saved (see its README); the tests that edit the text
/// edit this copy, so their patterns need one line end only.
fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// The plan's vias written into the board as through vias, as
/// `apply_copper` places them.
fn with_plan(text: &str, plan: &Value) -> String {
    let text = lf(text);
    let mut copper = String::new();
    for via in plan["vias"].as_array().unwrap() {
        let at = point(&via["position"]);
        copper += &format!(
            "\t(via\n\t\t(at {} {})\n\t\t(size {})\n\t\t(drill {})\n\t\t(layers \"F.Cu\" \"B.Cu\")\n\
             \t\t(net \"{}\")\n\t\t(uuid \"{}\")\n\t)\n",
            at.0,
            at.1,
            via["size"],
            via["drill"],
            via["net"].as_str().unwrap(),
            uuid::Uuid::new_v4()
        );
    }
    // Where KiCad writes vias: before the zones, or before the closing
    // `(embedded_fonts …)` on a board without zones.
    let at = text
        .find("\n\t(zone\n")
        .or_else(|| text.find("\n\t(embedded_fonts"))
        .unwrap()
        + 1;
    format!("{}{copper}{}", &text[..at], &text[at..])
}

/// Each item on the fixture's path is one case (see its README).
#[tokio::test]
async fn the_fence_follows_the_outline_and_reports_each_case() {
    let (_dir, _board, body) = fence(FIXTURE, json!({})).await;
    assert_eq!(body["status"], "planned", "{body:#}");
    assert_eq!(body["inset_mm"], 0.81);
    assert_eq!(body["inset_source"], "copper_edge_clearance");
    assert_eq!(body["max_gap_mm"], 10.0);
    assert_eq!(
        body["outline"],
        json!({
            "outline_count": 1, "cutout_count": 1, "open_chain_count": 0,
            "self_crossing_count": 0, "crossing_pair_count": 0, "unreadable_piece_count": 0
        })
    );
    let loops = body["loops"].as_array().unwrap();
    assert_eq!(loops.len(), 1, "{body:#}");
    assert_eq!(loops[0]["length_mm"], 201.064);
    assert_eq!(loops[0]["position_count"], 40);
    assert_eq!(point(&loops[0]["start"]), (103.01, 50.81));

    assert_eq!(indices(&body, "existing"), [0, 17]);
    let shifted: Vec<(u64, String, f64)> = body["shifted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let by = &s["blocked_by"];
            let what = match by["kind"].as_str().unwrap() {
                "pad" => format!("pad {}", by["pad"].as_str().unwrap()),
                kind => kind.to_string(),
            };
            (
                s["index"].as_u64().unwrap(),
                what,
                s["shift_mm"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shifted,
        [
            (3, "pad J1.1".to_string(), 0.8),
            // The blind via is no fence via, and in the way.
            (5, "via".to_string(), 0.8),
            (7, "pad J2.1".to_string(), 1.0),
            (9, "track".to_string(), 0.7),
            (35, "board_edge".to_string(), -0.2),
        ],
        "{body:#}"
    );
    let dropped: Vec<(u64, &str)> = body["dropped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            let by = &d["blocked_by"];
            let what = by["pad"].as_str().unwrap_or(by["kind"].as_str().unwrap());
            (d["index"].as_u64().unwrap(), what)
        })
        .collect();
    assert_eq!(
        dropped,
        [
            (14, "J3.1"),
            (29, "rule_area"),
            (30, "rule_area"),
            (36, "cutout")
        ],
        "{body:#}"
    );
    let gaps: Vec<f64> = body["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["length_mm"].as_f64().unwrap())
        .collect();
    assert_eq!(gaps, [10.053, 15.08, 10.253], "{body:#}");

    let vias = body["plan"]["vias"].as_array().unwrap();
    assert_eq!(vias.len(), 40 - 2 - 4);
    assert_eq!(body["planned_count"], 34);
    for via in vias {
        assert_eq!(via["net"], "GND");
        assert_eq!(
            (via["size"].as_f64(), via["drill"].as_f64()),
            (Some(0.6), Some(0.3))
        );
    }
    // Shifted vias keep half the spacing from their neighbours.
    for (i, a) in vias.iter().enumerate() {
        for b in &vias[i + 1..] {
            let d = dist(point(&a["position"]), point(&b["position"]));
            assert!(d >= 2.5, "{a} and {b} are {d} apart");
        }
    }
    assert_eq!(
        body["coverage"],
        json!({ "status": "complete", "gaps": [] })
    );
    assert_eq!(body["sources"]["board"], board_source::FROM_SAVED_BOARD);
}

/// The existing vias cover the positions: planning again on the board with
/// the plan applied proposes nothing.
#[tokio::test]
async fn planning_again_on_the_stitched_board_adds_nothing() {
    let (_dir, _board, first) = fence(FIXTURE, json!({})).await;
    let stitched = with_plan(FIXTURE, &first["plan"]);
    let (_dir, _board, again) = fence(&stitched, json!({})).await;
    assert_eq!(again["status"], "already_stitched", "{again:#}");
    assert_eq!(again["planned_count"], 0, "{again:#}");
    assert_eq!(again["existing_count"], 36, "{again:#}");
    assert_eq!(indices(&again, "dropped"), [14, 29, 30, 36], "{again:#}");
    let note = again["note"].as_str().unwrap();
    assert!(note.contains("the other 4 have none"), "{note}");
}

/// However far max_shift_mm allows, a position moves less than half the step
/// between positions, so its via projects back onto it; positions that find
/// no site that close are dropped.
#[tokio::test]
async fn a_shift_stays_under_half_the_step() {
    for spacing in [2.5, 5.0] {
        let (_dir, _board, body) = fence(
            FIXTURE,
            json!({ "spacing_mm": spacing, "max_shift_mm": 10.0 }),
        )
        .await;
        let step = body["loops"][0]["step_mm"].as_f64().unwrap();
        let limit = body["loops"][0]["shift_limit_mm"].as_f64().unwrap();
        assert!(limit < step / 2.0, "spacing {spacing}: {limit} {step}");
        let shifts: Vec<f64> = body["shifted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["shift_mm"].as_f64().unwrap())
            .collect();
        assert!(!shifts.is_empty(), "spacing {spacing}: {body:#}");
        assert!(
            shifts.iter().all(|by| by.abs() <= limit + 1e-9),
            "spacing {spacing}, step {step}: {shifts:?}"
        );
        assert!(body["dropped_count"].as_u64().unwrap() > 0, "{body:#}");
    }
}

/// A fence planned over the vias of another fence, at another spacing, is
/// planned again unchanged: the existing vias off its positions cover the
/// positions they project onto, and its own vias project back onto theirs.
#[tokio::test]
async fn planning_again_over_another_fence_adds_nothing() {
    for (name, original) in boards() {
        for (before, spacing) in [(3.3, 5.0), (7.5, 2.0), (5.0, 3.0)] {
            let (_dir, _board, other) = fence(&original, json!({ "spacing_mm": before })).await;
            let board = with_plan(&original, &other["plan"]);
            let arguments = json!({ "spacing_mm": spacing });
            let (_dir, _board, first) = fence(&board, arguments.clone()).await;
            let case = format!("{name}: {before} then {spacing}");
            assert!(
                first["existing_count"].as_u64().unwrap() > 0,
                "{case}: {first:#}"
            );
            // Each planned via keeps half the spacing from the vias already there.
            for via in first["plan"]["vias"].as_array().unwrap() {
                let at = point(&via["position"]);
                for there in other["plan"]["vias"].as_array().unwrap() {
                    let d = dist(at, point(&there["position"]));
                    assert!(d >= spacing / 2.0, "{case}: {at:?} {d}: {first:#}");
                }
            }
            let stitched = with_plan(&board, &first["plan"]);
            let (_dir, _board, again) = fence(&stitched, arguments).await;
            assert_eq!(again["planned_count"], 0, "{case}: {again:#}");
            assert_eq!(
                indices(&again, "dropped"),
                indices(&first, "dropped"),
                "{case}: {again:#}"
            );
        }
    }
}

/// Each loop gets its own positions and step; a loop shorter than one and a
/// half spacings gets one position; the reports name the loop.
#[tokio::test]
async fn two_loops_get_their_own_positions() {
    let (_dir, _board, body) = fence(TWO_LOBES, json!({})).await;
    assert_eq!(body["status"], "planned", "{body:#}");
    assert_eq!(body["coverage"]["status"], "complete", "{body:#}");
    let loops = body["loops"].as_array().unwrap();
    assert_eq!(loops.len(), 2, "{body:#}");
    assert_eq!(loops[0]["position_count"], 27, "{body:#}");
    assert_eq!(loops[0]["step_mm"], 4.961, "{body:#}");
    assert_eq!(loops[1]["position_count"], 1, "{body:#}");
    assert_eq!(loops[1]["step_mm"], loops[1]["length_mm"], "{body:#}");
    assert_eq!(point(&loops[1]["start"]), (142.808, 63.56), "{body:#}");
    let existing: Vec<(u64, u64, P)> = body["existing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["loop"].as_u64().unwrap(),
                e["index"].as_u64().unwrap(),
                point(&e["via"]),
            )
        })
        .collect();
    assert_eq!(
        existing,
        [(0, 3, (118.0, 50.81)), (1, 0, (142.7, 64.25))],
        "{body:#}"
    );
    assert_eq!(body["planned_count"], 26, "{body:#}");

    // Without the via in the small lobe, its one position gets a via, at the
    // loop's start.
    let (_dir, _board, body) = fence(&two_lobes_with_an_empty_small_lobe(), json!({})).await;
    assert_eq!(body["planned_count"], 27, "{body:#}");
    let last = body["plan"]["vias"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert!(
        dist(point(&last["position"]), (142.808, 63.56)) < 1e-3,
        "{body:#}"
    );
}

/// A via within half the spacing of two loops covers a position of the loop
/// nearer to it only.
#[tokio::test]
async fn a_via_near_two_loops_covers_a_position_of_the_nearer() {
    // At spacing 7 the via in the small lobe, 0.22 mm from its loop, is also
    // within 3.5 mm (3.0 mm) of the large lobe's.
    let (_dir, _board, body) = fence(TWO_LOBES, json!({ "spacing_mm": 7.0 })).await;
    let covering: Vec<(u64, u64)> = body["existing"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| point(&e["via"]) == (142.7, 64.25))
        .map(|e| (e["loop"].as_u64().unwrap(), e["index"].as_u64().unwrap()))
        .collect();
    assert_eq!(covering, [(1, 0)], "{body:#}");
    assert_eq!(body["loops"][0]["position_count"], 19, "{body:#}");
    assert_eq!(body["planned_count"], 18, "{body:#}");
}

/// Gaps are measured from where an existing via stands along the path, not
/// from the position it covers.
#[tokio::test]
async fn a_gap_is_measured_from_the_existing_via() {
    let (_dir, _board, first) = fence(FIXTURE, json!({})).await;
    let step = first["loops"][0]["step_mm"].as_f64().unwrap();
    let top = point(&first["loops"][0]["start"]).1;
    // A via on the top straight with a neighbour past it, moved 1.5 mm along
    // the path (+x there): still within half a step of its position.
    let mut plan = first["plan"].clone();
    let vias = plan["vias"].as_array_mut().unwrap();
    let on_top: Vec<usize> = (0..vias.len())
        .filter(|&i| (point(&vias[i]["position"]).1 - top).abs() < 1e-6)
        .collect();
    assert!(on_top.len() >= 3, "{first:#}");
    let moved = on_top[1];
    let x = vias[moved]["position"]["x"].as_f64().unwrap() + 1.5;
    vias[moved]["position"]["x"] = json!(x);
    let board = with_plan(FIXTURE, &plan);
    let (_dir, _board, again) = fence(&board, json!({ "max_gap_mm": step + 0.75 })).await;
    assert_eq!(again["planned_count"], 0, "{again:#}");
    let to_moved: Vec<&Value> = again["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| dist(point(&g["to"]), (x, top)) < 1e-3)
        .collect();
    assert_eq!(to_moved.len(), 1, "{again:#}");
    let length = to_moved[0]["length_mm"].as_f64().unwrap();
    assert!((length - (step + 1.5)).abs() < 2e-3, "{length}: {again:#}");
}

/// Planning again on the board with a plan applied adds nothing and drops
/// the same positions, whatever the spacing and the shift allowed.
#[tokio::test]
async fn planning_again_adds_nothing_for_any_spacing_or_shift() {
    for (name, board) in boards() {
        for spacing in [1.5, 2.0, 2.5, 3.0, 3.3, 4.0, 5.0, 7.5] {
            for max_shift in [0.5, 2.0, 4.0] {
                let arguments = json!({ "spacing_mm": spacing, "max_shift_mm": max_shift });
                let (_dir, _board, first) = fence(&board, arguments.clone()).await;
                let stitched = with_plan(&board, &first["plan"]);
                let (_dir, _board, again) = fence(&stitched, arguments).await;
                let case = format!("{name}, spacing {spacing}, max_shift {max_shift}");
                assert_eq!(again["planned_count"], 0, "{case}: {again:#}");
                assert_eq!(
                    again["existing_count"].as_u64().unwrap(),
                    first["planned_count"].as_u64().unwrap()
                        + first["existing_count"].as_u64().unwrap(),
                    "{case}: {again:#}"
                );
                assert_eq!(
                    indices(&again, "dropped"),
                    indices(&first, "dropped"),
                    "{case}: {again:#}"
                );
            }
        }
    }
}

/// The smallest inset the handler accepts keeps every via clear of the board
/// edge: only the slot's own edge blocks a position, as at the default.
#[tokio::test]
async fn the_smallest_inset_keeps_the_edge_clearance() {
    let edge_blocks = |body: &Value| {
        body["shifted"]
            .as_array()
            .unwrap()
            .iter()
            .chain(body["dropped"].as_array().unwrap())
            .filter(|e| e["blocked_by"]["kind"] == "board_edge")
            .count()
    };
    let (_dir, _board, body) = fence(FIXTURE, json!({ "inset_mm": 0.801 })).await;
    assert_eq!(body["status"], "planned", "{body:#}");
    assert_eq!(edge_blocks(&body), 1, "{body:#}");
    let (_dir, _board, body) = fence(FIXTURE, json!({})).await;
    assert_eq!(edge_blocks(&body), 1, "{body:#}");
}

/// The fixture with its Edge.Cuts outline replaced by `outline` (one top-level
/// item).
fn with_outline(outline: &str) -> String {
    let mut text = lf(FIXTURE);
    while let Some(start) = text
        .match_indices("\n\t(gr_")
        .map(|(at, _)| at + 1)
        .find(|&at| {
            let end = at + text[at..].find("\n\t)\n").unwrap();
            text[at..end].contains("(layer \"Edge.Cuts\")")
        })
    {
        let end = start + text[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
        text.replace_range(start..end, "");
    }
    let at = text.find("\n\t(embedded_fonts").unwrap() + 1;
    text.insert_str(at, &format!("\t{outline}\n"));
    text
}

/// A gr_poly edge carries the arc tolerance in the edge check, as an arc
/// does: at the least inset, a site on its slanted sides keeps the copper to
/// edge clearance after its nanometre rounding.
#[tokio::test]
async fn the_smallest_inset_keeps_the_edge_clearance_of_a_polygon() {
    let text = with_outline(
        "(gr_poly (pts (xy 99.3 49.1) (xy 160.7 49.7) (xy 160.2 90.9) (xy 99.8 90.3)) \
         (stroke (width 0.05) (type solid)) (fill no) (layer \"Edge.Cuts\") \
         (uuid \"6a3c1b0e-0000-4000-8000-000000000301\"))",
    );
    for extra in [json!({ "inset_mm": 0.801 }), json!({})] {
        let (_dir, _board, body) = fence(&text, extra).await;
        assert_eq!(body["status"], "planned", "{body:#}");
        assert_eq!(body["outline"]["outline_count"], 1, "{body:#}");
        assert_eq!(body["outline"]["cutout_count"], 0, "{body:#}");
        let edge_blocks: Vec<&Value> = body["shifted"]
            .as_array()
            .unwrap()
            .iter()
            .chain(body["dropped"].as_array().unwrap())
            .filter(|e| e["blocked_by"]["kind"] == "board_edge")
            .collect();
        assert!(edge_blocks.is_empty(), "{edge_blocks:#?}");
    }
}

#[tokio::test]
async fn with_no_shift_a_blocked_position_is_dropped() {
    let (_dir, _board, body) = fence(FIXTURE, json!({ "max_shift_mm": 0 })).await;
    assert_eq!(body["shifted"], json!([]), "{body:#}");
    assert_eq!(
        indices(&body, "dropped"),
        [3, 5, 7, 9, 14, 29, 30, 35, 36],
        "{body:#}"
    );
}

/// With `skip_existing` false an existing via counts for nothing but an
/// obstacle.
#[tokio::test]
async fn without_skip_existing_the_vias_on_the_path_are_obstacles() {
    let (_dir, _board, body) = fence(FIXTURE, json!({ "skip_existing": false })).await;
    assert_eq!(body["existing_count"], 0, "{body:#}");
    let blocked_by_via: Vec<u64> = body["shifted"]
        .as_array()
        .unwrap()
        .iter()
        .chain(body["dropped"].as_array().unwrap())
        .filter(|e| e["blocked_by"]["kind"] == "via")
        .map(|e| e["index"].as_u64().unwrap())
        .collect();
    assert_eq!(blocked_by_via, [0, 5, 17], "{body:#}");
}

#[tokio::test]
async fn a_larger_inset_or_spacing_is_followed() {
    let (_dir, _board, body) = fence(
        FIXTURE,
        json!({ "inset_mm": 2.0, "spacing_mm": 10.0, "max_gap_mm": 25.0 }),
    )
    .await;
    assert_eq!(body["inset_mm"], 2.0);
    assert_eq!(body["inset_source"], "argument");
    let loops = body["loops"].as_array().unwrap();
    assert_eq!(loops.len(), 1);
    let count = loops[0]["position_count"].as_u64().unwrap();
    let length = loops[0]["length_mm"].as_f64().unwrap();
    assert_eq!(count, (length / 10.0).round() as u64);
    // 2 mm inside: the path starts on the top edge's straight, past the
    // corner arc.
    assert_eq!(point(&loops[0]["start"]).1, 52.0);
}

#[tokio::test]
async fn a_shifted_via_keeps_half_the_spacing_from_the_planned_ones() {
    // At a spacing of 3 mm the shifted positions come close to their
    // neighbours: each keeps spacing_mm / 2 from every planned via.
    let (_dir, _board, body) =
        fence(FIXTURE, json!({ "spacing_mm": 3.0, "max_shift_mm": 10.0 })).await;
    let vias: Vec<P> = body["plan"]["vias"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| point(&v["position"]))
        .collect();
    assert!(body["shifted_count"].as_u64().unwrap() > 0, "{body:#}");
    for (i, a) in vias.iter().enumerate() {
        for b in &vias[i + 1..] {
            assert!(dist(*a, *b) >= 1.5, "{a:?} and {b:?}: {body:#}");
        }
    }
}

#[tokio::test]
async fn an_inset_too_large_for_the_board_leaves_no_path() {
    let (_dir, _board, body) = fence(FIXTURE, json!({ "inset_mm": 25.0 })).await;
    assert_eq!(body["status"], "no_path", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]));
}

/// An Edge.Cuts chain that does not close: KiCad builds no board outline,
/// so no fence is planned, and coverage names the open outline.
#[tokio::test]
async fn an_outline_that_does_not_close_plans_nothing() {
    // A stray line beside the closed outline.
    let fixture = lf(FIXTURE);
    let stray = fixture.replacen(
        "\n\t(gr_line\n",
        "\n\t(gr_line (start 130 60) (end 131 61) (stroke (width 0.05) (type default)) (layer \"Edge.Cuts\") (uuid \"6a3c1b0e-0000-4000-8000-000000000001\"))\n\t(gr_line\n",
        1,
    );
    let (_dir, _board, body) = fence(&stray, json!({})).await;
    assert_eq!(body["status"], "no_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(body["loops"], json!([]), "{body:#}");
    assert_eq!(
        body["outline"],
        json!({
            "outline_count": 1, "cutout_count": 1, "open_chain_count": 1,
            "self_crossing_count": 0, "crossing_pair_count": 0, "unreadable_piece_count": 0
        })
    );
    assert!(
        body["note"].as_str().unwrap().contains("do not close"),
        "{body:#}"
    );
    assert_eq!(body["coverage"]["status"], "partial");
    assert_eq!(body["coverage"]["gaps"], json!(["open_outline"]));

    // The outline's top edge removed, and a 20 x 15 mm window drawn: the
    // window and the slot are all that close, and neither is fenced as if it
    // were the board.
    let start = fixture.find("(start 103 50)").unwrap();
    let begin = fixture[..start].rfind("\n\t(gr_line").unwrap() + 1;
    let end = begin + fixture[begin..].find("\n\t)\n").unwrap() + 4;
    let window = "\t(gr_rect (start 120 60) (end 140 75) (stroke (width 0.05) (type default)) \
                  (fill no) (layer \"Edge.Cuts\") (uuid \"6a3c1b0e-0000-4000-8000-000000000002\"))\n";
    let open = format!("{}{window}{}", &fixture[..begin], &fixture[end..]);
    let (_dir, _board, body) = fence(&open, json!({})).await;
    assert_eq!(body["status"], "no_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(
        body["outline"]["outline_count"], 2,
        "the window and the slot: {body:#}"
    );
    assert_eq!(
        body["outline"]["open_chain_count"], 1,
        "one chain, arcs included: {body:#}"
    );
    assert_eq!(body["coverage"]["gaps"], json!(["open_outline"]));
}

#[tokio::test]
async fn refusals_name_the_argument() {
    let (_dir, board) = board_in_temp_dir(FIXTURE);
    for (arguments, field, reason_part) in [
        (json!({}), "spacing_mm", "missing"),
        (
            json!({ "spacing_mm": 0.799 }),
            "spacing_mm",
            "least distance planned vias keep apart, 0.8 mm",
        ),
        (
            json!({ "spacing_mm": 5, "inset_mm": 0.8 }),
            "inset_mm",
            "use at least 0.801 mm",
        ),
        // Below the least inset, though it rounds up to it on the nanometre.
        (
            json!({ "spacing_mm": 5, "inset_mm": 0.80099951 }),
            "inset_mm",
            "use at least 0.801 mm",
        ),
        (
            json!({ "spacing_mm": 5, "net": "NOPE" }),
            "net",
            "no net 'NOPE'",
        ),
        (
            json!({ "spacing_mm": 5, "via_diameter_mm": 0.6, "via_drill_mm": 0.6 }),
            "via_drill_mm",
            "smaller than its diameter",
        ),
        (
            json!({ "spacing_mm": 2000 }),
            "spacing_mm",
            "maximum of 1000",
        ),
    ] {
        let mut arguments = arguments;
        arguments["board"] = json!(board);
        arguments["board_source"] = json!("saved");
        let (is_error, body) = served(arguments).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], field, "{body:#}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains(reason_part), "{reason_part}: {body:#}");
    }
}

/// An explicit via size the board's minimums refuse names the argument the
/// caller gave, served.
#[tokio::test]
async fn an_explicit_via_below_the_board_minimum_names_its_argument() {
    let project = project_without_via_minimums(|p| {
        p["board"]["design_settings"]["rules"]["min_via_diameter"] = json!(0.5);
    });
    let (is_error, body) = answer(
        FIXTURE,
        json!({ "spacing_mm": 5, "via_diameter_mm": 0.45, "via_drill_mm": 0.2 }),
        Some(project),
    )
    .await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "via_diameter_mm", "{body:#}");
}

/// The fixture with top-level `items` (one per line) added before
/// `(embedded_fonts …)`.
fn with_items(items: &[&str]) -> String {
    let text = lf(FIXTURE);
    let at = text.find("\n\t(embedded_fonts").unwrap() + 1;
    let mut added = String::new();
    for (i, item) in items.iter().enumerate() {
        added += &format!(
            "\t{} (stroke (width 0.05) (type default)) (layer \"Edge.Cuts\") \
             (uuid \"6a3c1b0e-0000-4000-8000-00000001{i:04}\"))\n",
            item.strip_suffix(')')
                .expect("an item ends in its closing parenthesis")
        );
    }
    format!("{}{added}{}", &text[..at], &text[at..])
}

/// The served answer for `text` with `arguments` (board and saved source
/// added), and a project beside the board when `project` is given.
async fn answer(text: &str, arguments: Value, project: Option<Value>) -> (bool, Value) {
    let (_dir, board) = board_in_temp_dir(text);
    if let Some(project) = project {
        std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
    }
    let mut arguments = arguments;
    arguments["board"] = json!(board);
    arguments["board_source"] = json!("saved");
    served(arguments).await
}

/// KiCad's project for the netclass fixture (GND in the Default class, via
/// 0.6 / 0.3 mm), its via minimums set to 0, then `edit`.
fn project_without_via_minimums(edit: impl FnOnce(&mut Value)) -> Value {
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
    ))
    .unwrap();
    let rules = &mut project["board"]["design_settings"]["rules"];
    for key in [
        "min_through_hole_diameter",
        "min_via_diameter",
        "min_via_annular_width",
    ] {
        rules[key] = json!(0.0);
    }
    edit(&mut project);
    project
}

/// An Edge.Cuts piece the model cannot read (a Bézier curve, which KiCad
/// chains into the outline): the outline is unknown, so nothing is planned.
#[tokio::test]
async fn an_outline_with_an_unreadable_piece_plans_nothing() {
    let text = with_items(&["(gr_curve (pts (xy 140 75) (xy 143 72) (xy 146 78) (xy 140 75)))"]);
    let (_dir, _board, body) = fence(&text, json!({})).await;
    assert_eq!(body["status"], "unsupported_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(body["loops"], json!([]), "{body:#}");
    assert_eq!(body["outline"]["unreadable_piece_count"], 1, "{body:#}");
    assert!(
        body["note"].as_str().unwrap().contains("cannot be read"),
        "{body:#}"
    );
    assert_eq!(
        body["coverage"]["gaps"],
        json!(["skipped_items"]),
        "{body:#}"
    );
}

/// A ring that crosses itself: KiCad builds no board outline from it.
#[tokio::test]
async fn a_ring_that_crosses_itself_plans_nothing() {
    // A bow tie with lobes of different size, inside the board.
    let text = with_items(&[
        "(gr_line (start 135 62) (end 145 68))",
        "(gr_line (start 145 68) (end 145 62))",
        "(gr_line (start 145 62) (end 135 65))",
        "(gr_line (start 135 65) (end 135 62))",
    ]);
    let (_dir, _board, body) = fence(&text, json!({})).await;
    assert_eq!(body["status"], "no_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(body["outline"]["self_crossing_count"], 1, "{body:#}");
    assert_eq!(body["outline"]["crossing_pair_count"], 0, "{body:#}");
    assert!(
        body["note"].as_str().unwrap().contains("cross themselves"),
        "{body:#}"
    );
    assert_eq!(
        body["coverage"]["gaps"],
        json!(["crossing_outline"]),
        "{body:#}"
    );
}

/// A cut-out across the outline, which KiCad subtracts from the board and
/// this tool does not model.
#[tokio::test]
async fn a_cutout_across_the_outline_plans_nothing() {
    let text = with_items(&["(gr_rect (start 155 72) (end 165 76) (fill no))"]);
    let (_dir, _board, body) = fence(&text, json!({})).await;
    assert_eq!(body["status"], "unsupported_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(body["outline"]["crossing_pair_count"], 1, "{body:#}");
    assert_eq!(body["outline"]["self_crossing_count"], 0, "{body:#}");
    assert!(
        body["note"]
            .as_str()
            .unwrap()
            .contains("cross or touch each other"),
        "{body:#}"
    );
    assert_eq!(
        body["coverage"]["gaps"],
        json!(["crossing_outline"]),
        "{body:#}"
    );

    // A cut-out that only meets the outline is one too: KiCad merges the two
    // areas and its DRC reports the outline as invalid. Along a side (flush),
    // at the vertices of a circle's chords on the right edge (x = 160), and at
    // a single point; and a circle whose chord vertex at 0° touches the edge.
    for item in [
        "(gr_rect (start 155 72) (end 160 76) (fill no))",
        "(gr_circle (center 160 75) (end 164 75) (fill no))",
        "(gr_circle (center 156 75) (end 160 75) (fill no))",
        "(gr_poly (pts (xy 155 70) (xy 160 72) (xy 155 74)) (fill no))",
    ] {
        let (_dir, _board, body) = fence(&with_items(&[item]), json!({ "spacing_mm": 2 })).await;
        assert_eq!(body["status"], "unsupported_outline", "{item}: {body:#}");
        assert_eq!(body["plan"]["vias"], json!([]), "{item}: {body:#}");
        assert_eq!(
            body["outline"]["crossing_pair_count"], 1,
            "{item}: {body:#}"
        );
        assert_eq!(
            body["coverage"]["gaps"],
            json!(["crossing_outline"]),
            "{item}: {body:#}"
        );
    }

    // A cut-out with a corner on a corner of the outline joins its chain of
    // Edge.Cuts pieces, which then does not close: no outline at all.
    let text = with_items(&["(gr_poly (pts (xy 125 84) (xy 122 80) (xy 128 80)) (fill no))"]);
    let (_dir, _board, body) = fence(&text, json!({ "spacing_mm": 2 })).await;
    assert_eq!(body["status"], "no_outline", "{body:#}");
    assert_eq!(body["plan"]["vias"], json!([]), "{body:#}");
    assert_eq!(body["outline"]["crossing_pair_count"], 0, "{body:#}");
    assert_eq!(
        body["coverage"]["gaps"],
        json!(["open_outline"]),
        "{body:#}"
    );

    // Two cut-outs inside the board: a circle of radius r at (150, 73) and a
    // triangle whose side from (152.2, 72.6) to (149, 75) is 1 mm from the
    // circle's centre, so r = 1 touches it at (150.6, 73.8), between the
    // chords' vertices. KiCad 10.0.9's DRC calls the outline invalid up to
    // 1.5 µm clear and accepts it 2 µm clear
    // (`outline_contact_1630` sweep, CodeRabbit's slanted-side case).
    let triangle = "(gr_poly (pts (xy 152.2 72.6) (xy 149 75) (xy 151.8 75.4)) (fill no))";
    for (end_x, pairs) in [("151", 1), ("150.9985", 1), ("150.99", 0)] {
        let circle = format!("(gr_circle (center 150 73) (end {end_x} 73) (fill no))");
        let (_dir, _board, body) = fence(
            &with_items(&[triangle, &circle]),
            json!({ "spacing_mm": 2 }),
        )
        .await;
        assert_eq!(
            body["outline"]["crossing_pair_count"], pairs,
            "{circle}: {body:#}"
        );
        if pairs == 1 {
            assert_eq!(body["status"], "unsupported_outline", "{circle}: {body:#}");
            assert_eq!(body["plan"]["vias"], json!([]), "{circle}: {body:#}");
        }
    }
    // 10 µm clear meets with the project's max_error at 20 µm.
    let circle = "(gr_circle (center 150 73) (end 150.99 73) (fill no))";
    let project = project_without_via_minimums(|project| {
        project["board"]["design_settings"]["rules"]["max_error"] = json!(0.02);
    });
    let (is_error, body) = answer(
        &with_items(&[triangle, circle]),
        json!({ "spacing_mm": 2 }),
        Some(project),
    )
    .await;
    assert!(!is_error, "{body:#}");
    assert_eq!(body["outline"]["crossing_pair_count"], 1, "{body:#}");
    // Straight sides are exact: a polygon 1 µm clear of the outline's edge
    // does not meet it, as KiCad's DRC accepts a straight cut-out 1 nm clear.
    let text = with_items(&["(gr_poly (pts (xy 155 70) (xy 159.999 72) (xy 155 74)) (fill no))"]);
    let (_dir, _board, body) = fence(&text, json!({ "spacing_mm": 2 })).await;
    assert_eq!(body["outline"]["crossing_pair_count"], 0, "{body:#}");

    // 0.1 mm inside the edge, the same rectangle is a cut-out of its own,
    // beside the fixture's.
    let text = with_items(&["(gr_rect (start 155 72) (end 159.9 76) (fill no))"]);
    let (_dir, _board, body) = fence(&text, json!({ "spacing_mm": 2 })).await;
    assert_eq!(body["status"], "planned", "{body:#}");
    assert_eq!(body["outline"]["crossing_pair_count"], 0, "{body:#}");
    assert_eq!(body["outline"]["cutout_count"], 2, "{body:#}");
}

/// The handler's own refusals besides invalid_argument, each with the
/// board or rules that cause it.
#[tokio::test]
async fn refusals_of_the_board_and_its_rules_have_their_kind() {
    let spacing = json!({ "spacing_mm": 5 });
    // A saved board that does not parse.
    let (is_error, body) = answer("(kicad_pcb (version", spacing.clone(), None).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");

    // An Edge.Cuts point KiCad cannot hold.
    let text = with_items(&["(gr_line (start 200 0) (end 3000 0))"]);
    let (is_error, body) = answer(&text, spacing.clone(), None).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("(3000, 0) mm is outside KiCad's coordinate range"),
        "{body:#}"
    );

    // More outline than the tool plans along: four nested 4 m squares.
    let text = with_items(&[
        "(gr_rect (start -2000 -2000) (end 2000 2000) (fill no))",
        "(gr_rect (start -1900 -1900) (end 1900 1900) (fill no))",
        "(gr_rect (start -1800 -1800) (end 1800 1800) (fill no))",
        "(gr_rect (start -1700 -1700) (end 1700 1700) (fill no))",
    ]);
    let (is_error, body) = answer(&text, spacing.clone(), None).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert!(
        format!("{}", body["error"]).contains("mm long in all"),
        "{body:#}"
    );

    // The net class's via breaks the board's minimum through hole.
    let project = project_without_via_minimums(|p| {
        p["board"]["design_settings"]["rules"]["min_through_hole_diameter"] = json!(0.35);
    });
    let (is_error, body) = answer(FIXTURE, spacing.clone(), Some(project)).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert!(
        format!("{}", body["error"]).contains("net class 'Default'"),
        "{body:#}"
    );

    // A drill that rounds to 0 nm, from the net class and as an argument.
    let project = project_without_via_minimums(|p| {
        for class in p["net_settings"]["classes"].as_array_mut().unwrap() {
            class["via_drill"] = json!(0.0000001);
        }
    });
    let (is_error, body) = answer(FIXTURE, spacing.clone(), Some(project)).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert!(
        format!("{}", body["error"]).contains("rounds to 0 nm"),
        "{body:#}"
    );
    let (is_error, body) = answer(
        FIXTURE,
        json!({ "spacing_mm": 5, "via_drill_mm": 0.0000001 }),
        Some(project_without_via_minimums(|_| {})),
    )
    .await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "via_drill_mm", "{body:#}");
    assert!(
        format!("{}", body["error"]).contains("rounds to 0 nm"),
        "{body:#}"
    );
}

/// The least spacing is the via diameter plus the larger of the net's
/// clearance and the board's minimum, or the drill plus hole to hole if
/// that is more.
#[tokio::test]
async fn the_least_spacing_follows_the_rules() {
    for (rule, value, least) in [
        ("min_clearance", 0.5, "1.1 mm"),
        ("min_hole_to_hole", 1.0, "1.3 mm"),
    ] {
        let project = project_without_via_minimums(|p| {
            p["board"]["design_settings"]["rules"][rule] = json!(value);
        });
        let (is_error, body) = answer(FIXTURE, json!({ "spacing_mm": 1.0 }), Some(project)).await;
        assert!(is_error, "{rule}: {body:#}");
        assert_eq!(body["error"]["field"], "spacing_mm", "{rule}: {body:#}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains(&format!("keep apart, {least}")),
            "{rule}: {reason}"
        );
    }
    let (is_error, body) = answer(
        FIXTURE,
        json!({ "spacing_mm": 0.8 }),
        Some(project_without_via_minimums(|_| {})),
    )
    .await;
    assert!(!is_error, "{body:#}");
}

/// An outline in more pieces than the tool plans along, a path with more
/// pieces than it takes, and a copper to edge clearance beyond what KiCad
/// accepts are refused before any search.
#[tokio::test]
async fn outlines_and_rules_beyond_the_limits_are_refused() {
    let plan_blocked = |body: &Value, part: &str| {
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
        assert!(
            format!("{}", body["error"]).contains(part),
            "{part}: {body:#}"
        );
    };
    let poly = |pts: Vec<P>| {
        let pts: String = pts
            .iter()
            .map(|p| format!(" (xy {} {})", p.0, p.1))
            .collect();
        with_outline(&format!(
            "(gr_poly (pts{pts}) (stroke (width 0.05) (type solid)) (fill no) \
             (layer \"Edge.Cuts\") (uuid \"6a3c1b0e-0000-4000-8000-000000000401\"))"
        ))
    };

    // A circle of 20100 corners.
    let n = 20_100;
    let circle = poly(
        (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                (130.0 + 80.0 * a.cos(), 70.0 + 80.0 * a.sin())
            })
            .collect(),
    );
    let (is_error, body) = answer(&circle, json!({ "spacing_mm": 5 }), None).await;
    assert!(is_error, "{body:#}");
    plan_blocked(&body, "20100 pieces");

    // A comb of 1000 teeth: at 50 mm inside, each corner between two teeth
    // turns into an arc of some 230 chords.
    let mut comb = vec![(0.0, -200.0), (2000.0, -200.0), (2000.0, 0.0)];
    for k in (0..1000).rev() {
        comb.push((2.0 * k as f64 + 1.0, 10.0));
        comb.push((2.0 * k as f64, 0.0));
    }
    let (is_error, body) = answer(
        &poly(comb),
        json!({ "spacing_mm": 5, "inset_mm": 50 }),
        None,
    )
    .await;
    assert!(is_error, "{body:#}");
    plan_blocked(&body, "before its loops are found");

    // 400 cut-outs in each of eight 0.5 mm cells: triangles with 0.012 mm
    // sides, their corners farther apart than KiCad's chaining tolerance, so
    // each cell's 1200 pieces are compared pair by pair.
    let triangles: Vec<String> = (0..8)
        .flat_map(|cell| (0..400).map(move |k| (cell, k)))
        .map(|(cell, k)| {
            let x = 130.005 + 0.5 * cell as f64 + 0.025 * (k % 20) as f64;
            let y = 70.005 + 0.025 * (k / 20) as f64;
            format!(
                "(gr_poly (pts (xy {x:.3} {y:.3}) (xy {:.3} {y:.3}) (xy {x:.3} {:.3})) (fill no))",
                x + 0.012,
                y + 0.012
            )
        })
        .collect();
    let refs: Vec<&str> = triangles.iter().map(String::as_str).collect();
    let dense = with_items(&refs);
    let (is_error, body) = answer(&dense, json!({ "spacing_mm": 5 }), None).await;
    assert!(is_error, "{body:#}");
    plan_blocked(&body, "segment comparisons");

    // A copper to edge clearance of 150 mm.
    let project = project_without_via_minimums(|p| {
        p["board"]["design_settings"]["rules"]["min_copper_edge_clearance"] = json!(150.0);
    });
    let (is_error, body) = answer(FIXTURE, json!({ "spacing_mm": 5 }), Some(project)).await;
    assert!(is_error, "{body:#}");
    plan_blocked(&body, "takes at most 25 mm");
}

/// A spacing that gives more positions than one plan takes is refused with
/// the spacing that fits; the work grows with the positions. A 1.5 m square
/// around the board at the least spacing of a tiny via gives about 23000.
#[tokio::test]
async fn too_many_positions_are_refused_by_spacing() {
    let text = with_items(&["(gr_rect (start -500 -500) (end 1000 1000) (fill no))"]);
    let tiny = json!({ "spacing_mm": 0.26, "via_diameter_mm": 0.004, "via_drill_mm": 0.002 });
    let (is_error, body) = answer(&text, tiny, Some(project_without_via_minimums(|_| {}))).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "spacing_mm", "{body:#}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains("plans at most 20000"), "{reason}");
}

/// At the least spacing, a shifted via comes closer to the planned ones than
/// the spacing unless the site check sees each planned via near it: every
/// pair keeps the clearances, as plan_zone_stitching checks them.
#[tokio::test]
async fn planned_vias_keep_their_clearances_at_the_smallest_spacing() {
    let (_dir, _board, body) = fence(FIXTURE, json!({ "spacing_mm": 0.8 })).await;
    let rules = &body["rules"];
    let (d, h) = (
        rules["via_diameter_mm"].as_f64().unwrap(),
        rules["via_drill_mm"].as_f64().unwrap(),
    );
    let least = (d + rules["clearance_mm"].as_f64().unwrap())
        .max(h + rules["hole_to_hole_mm"].as_f64().unwrap());
    let vias: Vec<P> = body["plan"]["vias"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| point(&v["position"]))
        .collect();
    assert!(vias.len() > 100, "{body:#}");
    for (i, a) in vias.iter().enumerate() {
        for b in &vias[i + 1..] {
            assert!(
                dist(*a, *b) >= least - 1e-6,
                "{a:?} and {b:?} closer than {least}"
            );
        }
    }
}

/// A blocker only a shifted site reaches: the items a position's search
/// sees reach as far as the shift does. Position 3 shifts 0.8 mm past pad
/// J1.1; a VCC track 0.55 mm beyond that site, outside what the position
/// itself reaches, sends the shift to the other side.
#[tokio::test]
async fn a_shifted_site_sees_the_items_near_it() {
    let text = lf(FIXTURE);
    let anchor = "(uuid \"af747551-78d8-43a0-84a8-cda36c0af2b2\")\n\t)\n";
    let at = text.find(anchor).expect("the SIG track") + anchor.len();
    let track = "\t(segment\n\t\t(start 119.44 50.3)\n\t\t(end 119.44 53)\n\t\t(width 0.25)\n\
                 \t\t(layer \"F.Cu\")\n\t\t(net \"VCC\")\n\
                 \t\t(uuid \"6a3c1b0e-0000-4000-8000-000000000201\")\n\t)\n";
    let text = format!("{}{track}{}", &text[..at], &text[at..]);
    let (_dir, _board, body) = fence(&text, json!({})).await;
    let third = body["shifted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["index"] == 3)
        .expect("position 3 shifted");
    assert_eq!(third["shift_mm"], -0.8, "{body:#}");
    assert_eq!(third["blocked_by"]["pad"], "J1.1", "{body:#}");
}

/// What the schema refuses before the handler runs, the handler's own
/// parsing refuses too.
#[test]
fn the_handler_checks_each_length_itself() {
    for (arguments, field) in [
        (json!({ "spacing_mm": 0 }), "spacing_mm"),
        (json!({ "spacing_mm": -1 }), "spacing_mm"),
        (json!({ "spacing_mm": "5" }), "spacing_mm"),
        (json!({ "spacing_mm": 5, "inset_mm": 0 }), "inset_mm"),
        (json!({ "spacing_mm": 5, "inset_mm": 101 }), "inset_mm"),
        (
            json!({ "spacing_mm": 5, "max_shift_mm": -0.1 }),
            "max_shift_mm",
        ),
        (json!({ "spacing_mm": 5, "max_gap_mm": 0 }), "max_gap_mm"),
        (
            json!({ "spacing_mm": 5, "skip_existing": "yes" }),
            "skip_existing",
        ),
        (json!({ "spacing_mm": 5, "net": "" }), "net"),
    ] {
        let refusal = match edge_args(&arguments) {
            Ok(_) => panic!("{arguments} was taken"),
            Err(refusal) => refusal,
        };
        let text = serde_json::to_string(&refusal.content).unwrap();
        assert!(
            text.contains(&format!("\\\"field\\\":\\\"{field}\\\"")),
            "{field}: {text}"
        );
    }
    let taken = edge_args(&json!({ "spacing_mm": 5, "max_shift_mm": 0 }))
        .ok()
        .unwrap();
    assert_eq!(
        (taken.max_shift, taken.max_gap, taken.skip_existing),
        (0.0, 10.0, true)
    );
}

/// The plan is `apply_copper`'s own argument shape: served `apply_copper`
/// takes it through its schema and request checks, and stops only at the
/// KiCad connection this test does not have.
#[tokio::test]
async fn the_plan_passes_apply_copper_request_checks() {
    let (_dir, board, body) = fence(FIXTURE, json!({})).await;
    let handler = crate::test_handler(ServerConfig {
        ipc_address: UNREACHABLE_IPC.into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let mut arguments = body["plan"].clone();
    arguments["board"] = json!(board);
    arguments["dry_run"] = json!(true);
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "apply_copper", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let reply: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["error"]["kind"], "editor_unavailable", "{reply:#}");
}

/// KiCad's DRC finds no error on the fixture, nor with the plan written in;
/// and it finds a GND via too near a pad or the edge, so its silence counts.
///
///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib edge_stitching -- --include-ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn kicad_drc_finds_no_error_after_the_plan() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());
    // kicad-cli runs with a KiCad configuration of its own in a temporary
    // directory, set for the child process only, so the test neither reads
    // nor writes the user's KiCad settings (KICAD_CONFIG_HOME replaces the
    // settings path on every platform: `PATHS::CalculateUserSettingsPath`,
    // `common/paths.cpp`).
    let config = tempfile::tempdir().unwrap();
    let errors = |board: &Path| -> Vec<String> {
        let report = board.with_extension("drc.json");
        let status = std::process::Command::new(&cli)
            .env("KICAD_CONFIG_HOME", config.path())
            .args([
                "pcb",
                "drc",
                "--format",
                "json",
                "--severity-all",
                "--output",
            ])
            .arg(&report)
            .arg(board)
            .status()
            .unwrap();
        // kicad-cli exits 0 with or without violations (no --exit-code-violations).
        assert!(status.success(), "kicad-cli: {status}");
        let report: Value =
            serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["severity"] == "error")
            .map(|v| {
                let items: Vec<&str> = v["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["description"].as_str().unwrap())
                    .collect();
                format!("{}: {}", v["type"].as_str().unwrap(), items.join(" / "))
            })
            .collect()
    };
    let (_dir, board, body) = fence(FIXTURE, json!({})).await;
    let before = errors(&board);
    assert!(before.is_empty(), "{before:#?}");

    let stitched = with_plan(FIXTURE, &body["plan"]);
    std::fs::write(&board, &stitched).unwrap();
    let after = errors(&board);
    assert!(after.is_empty(), "{after:#?}");

    // The control: 0.1 mm from J2's pad, and 0.79 mm from the top edge.
    let bad = json!({ "vias": [
        { "position": { "x": 137.296, "y": 51.3 }, "size": 0.6, "drill": 0.3, "net": "GND" },
        { "position": { "x": 145.0, "y": 50.79 }, "size": 0.6, "drill": 0.3, "net": "GND" },
    ]});
    std::fs::write(&board, with_plan(&stitched, &bad)).unwrap();
    let found = errors(&board);
    assert!(
        found
            .iter()
            .any(|e| e.starts_with("clearance:") && e.contains("J2")),
        "{found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|e| e.starts_with("copper_edge_clearance:")),
        "{found:#?}"
    );

    // The two-lobe board, with its plans for spacing 5 and 7.
    for spacing in [5.0, 7.0] {
        let (_dir, board, body) = fence(TWO_LOBES, json!({ "spacing_mm": spacing })).await;
        let before = errors(&board);
        assert!(before.is_empty(), "{before:#?}");
        std::fs::write(&board, with_plan(TWO_LOBES, &body["plan"])).unwrap();
        let after = errors(&board);
        assert!(after.is_empty(), "spacing {spacing}: {after:#?}");
    }
    // The control: a GND via in the neck, its copper 0.45 mm from both edges.
    let (_dir, board) = board_in_temp_dir(TWO_LOBES);
    let bad = json!({ "vias": [
        { "position": { "x": 141.0, "y": 64.25 }, "size": 0.6, "drill": 0.3, "net": "GND" },
    ]});
    std::fs::write(&board, with_plan(TWO_LOBES, &bad)).unwrap();
    let found = errors(&board);
    assert!(
        found
            .iter()
            .any(|e| e.starts_with("copper_edge_clearance:")),
        "{found:#?}"
    );
}

fn loop_length(points: &[P]) -> f64 {
    LoopPath::new(points.to_vec()).length
}

/// A long slanted segment takes as many cells as its length, not its
/// bounding box's area.
#[test]
fn a_long_slanted_segment_takes_cells_by_its_length() {
    let tip = [(0.0, 0.02), (0.02, 0.0), (100.0, 100.0)];
    let entries: usize = segment_index(&tip, 1.62).values().map(Vec::len).sum();
    // Two sides of about 141 mm, about 87 cells each by length, 3800 by area.
    assert!(entries < 400, "{entries}");
    // The tip is thinner than the inset: no loop.
    assert!(
        inset_path(&tip, 0.81, &mut InsetBudget::default())
            .unwrap()
            .0
            .is_empty()
    );
}

/// A segment on a cell's edge is in the cells on both sides of it, so one
/// that meets it there shares a cell with it whichever way rounding goes.
#[test]
fn a_segment_on_a_cell_edge_is_in_the_cells_on_both_sides() {
    let ring = [(0.2, 1.0), (0.8, 1.0), (1.0, 0.5)];
    let index = segment_index(&ring, 1.0);
    let cells_of = |i: usize| -> Vec<(i64, i64)> {
        let mut cells: Vec<(i64, i64)> = index
            .iter()
            .filter(|(_, list)| list.contains(&i))
            .map(|(cell, _)| *cell)
            .collect();
        cells.sort();
        cells
    };
    // y = 1 exactly: rows 0 and 1.
    assert_eq!(cells_of(0), [(0, 0), (0, 1)]);
    // Ends at x = 1 exactly: columns 0 and 1.
    assert!(cells_of(2).contains(&(1, 0)), "{:?}", cells_of(2));
    assert!(cells_of(2).contains(&(0, 0)), "{:?}", cells_of(2));
}

/// The closed loops of the inset path, asserting that every chain closes.
fn inset_loops(ring: &[P], d: f64) -> Vec<Vec<P>> {
    let (loops, open) = inset_path(ring, d, &mut InsetBudget::default()).unwrap();
    assert_eq!(open, 0, "an inset chain did not close");
    loops
}

fn ring_of(edges: &[Edge]) -> Vec<P> {
    let (rings, _, open) = chain_rings(edges);
    assert_eq!((rings.len(), open), (1, 0), "{rings:?}");
    rings.into_iter().next().unwrap()
}

/// Every point of `loop_points`, and the middle of each of its pieces, lies
/// `d` inside `ring` (no closer, and within `slack` of it).
fn assert_at_inset(ring: &[P], loop_points: &[P], d: f64, slack: f64) {
    let n = loop_points.len();
    for i in 0..n {
        let (a, b) = (loop_points[i], loop_points[(i + 1) % n]);
        for p in [a, ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)] {
            assert!(ring_contains(ring, p), "{p:?} outside");
            let gap = ring_edges(ring)
                .map(|(c, e)| point_segment_distance(p, c, e))
                .fold(f64::INFINITY, f64::min);
            assert!(
                gap >= d - 1e-6 && gap <= d + slack,
                "{p:?} is {gap} from the ring, want {d}"
            );
        }
    }
}

#[test]
fn a_square_insets_to_a_square() {
    let ring = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    let loops = inset_loops(&ring, 1.0);
    assert_eq!(loops.len(), 1, "{loops:?}");
    assert!((loop_length(&loops[0]) - 32.0).abs() < 1e-9);
    assert_at_inset(&ring, &loops[0], 1.0, 1e-9);
    // Either way round.
    let mut reversed = ring.clone();
    reversed.reverse();
    let loops = inset_loops(&reversed, 1.0);
    assert_eq!(loops.len(), 1);
    assert!((loop_length(&loops[0]) - 32.0).abs() < 1e-9);
}

#[test]
fn a_rounded_corner_keeps_its_centre() {
    // Corner radius 3: inset 1 leaves radius 2, inset 4 a sharp corner.
    let ring = ring_of(&rect_edges((0.0, 0.0), (20.0, 10.0), 3.0));
    let loops = inset_loops(&ring, 1.0);
    assert_eq!(loops.len(), 1);
    let want = 2.0 * (18.0 - 4.0) + 2.0 * (8.0 - 4.0) + std::f64::consts::TAU * 2.0;
    assert!(
        (loop_length(&loops[0]) - want).abs() < 0.01,
        "{} vs {want}",
        loop_length(&loops[0])
    );
    assert_at_inset(&ring, &loops[0], 1.0, 0.002);

    let loops = inset_loops(&ring, 4.0);
    assert_eq!(loops.len(), 1);
    // A 12 x 2 rectangle: sharp corners, 4 from the straight sides; the
    // corners are farther from the rounded ones.
    assert!(
        (loop_length(&loops[0]) - 28.0).abs() < 0.01,
        "{}",
        loop_length(&loops[0])
    );
}

#[test]
fn a_corner_into_the_outline_becomes_an_arc() {
    let ring = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 4.0),
        (4.0, 4.0),
        (4.0, 10.0),
        (0.0, 10.0),
    ];
    let loops = inset_loops(&ring, 1.0);
    assert_eq!(loops.len(), 1, "{loops:?}");
    let want = 30.0 + std::f64::consts::FRAC_PI_2;
    assert!(
        (loop_length(&loops[0]) - want).abs() < 0.01,
        "{} vs {want}",
        loop_length(&loops[0])
    );
    assert_at_inset(&ring, &loops[0], 1.0, 0.002);
}

/// A lobe behind a neck, whose sides beside the neck's mouth are shorter than
/// the inset, keeps its loop: its corners are where the arcs round the mouth
/// meet its moved top and bottom edges, not where its short sides' moved
/// edges would meet them.
#[test]
fn a_lobe_with_sides_shorter_than_the_inset_keeps_its_loop() {
    // The two-lobe fixture's outline (edge_stitching_two_lobes_kicad10).
    let ring = vec![
        (100.0, 50.0),
        (140.0, 50.0),
        (140.0, 63.5),
        (142.0, 63.5),
        (142.0, 62.75),
        (145.5, 62.75),
        (145.5, 65.75),
        (142.0, 65.75),
        (142.0, 65.0),
        (140.0, 65.0),
        (140.0, 80.0),
        (100.0, 80.0),
    ];
    let loops = inset_loops(&ring, 0.81);
    assert_eq!(loops.len(), 2, "{loops:?}");
    for l in &loops {
        assert_at_inset(&ring, l, 0.81, 0.002);
    }
    // The small lobe's loop: its right side and its top and bottom edges,
    // 3.5 - 0.81 - 0.8078 mm long where the arcs round the mouth take over.
    let small = loops
        .iter()
        .find(|l| l.iter().all(|p| p.0 > 141.0))
        .expect("the small lobe's loop");
    let xs = small.iter().map(|p| p.0);
    let (lo, hi) = xs.fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
    assert!((hi - 144.69).abs() < 1e-6, "{hi}");
    // The two arcs round the mouth's corners meet 0.306 mm right of the mouth.
    assert!((lo - 142.306).abs() < 0.002, "{lo}");
}

#[test]
fn a_narrow_neck_splits_the_path() {
    // Two 10 mm squares joined by a neck 1 mm wide: an inset of 1 mm cannot
    // pass it.
    let ring = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 4.5),
        (15.0, 4.5),
        (15.0, 0.0),
        (25.0, 0.0),
        (25.0, 10.0),
        (15.0, 10.0),
        (15.0, 5.5),
        (10.0, 5.5),
        (10.0, 10.0),
        (0.0, 10.0),
    ];
    let loops = inset_loops(&ring, 1.0);
    assert_eq!(loops.len(), 2, "{loops:?}");

    // Splitting the path at the neck spends the request's budget, and stops
    // when either part of it runs out.
    let mut budget = InsetBudget::default();
    inset_path(&ring, 1.0, &mut budget).unwrap();
    let full = InsetBudget::default();
    assert!(
        budget.tests < full.tests && budget.cuts < full.cuts,
        "{budget:?}"
    );
    let spent = InsetBudget {
        tests: full.tests - budget.tests,
        cuts: full.cuts - budget.cuts,
    };
    let mut exact = spent;
    assert!(inset_path(&ring, 1.0, &mut exact).is_ok());
    for (short, limit) in [
        (
            InsetBudget {
                tests: spent.tests - 1,
                ..spent
            },
            InsetLimit::Tests,
        ),
        (
            InsetBudget {
                cuts: spent.cuts - 1,
                ..spent
            },
            InsetLimit::Cuts,
        ),
    ] {
        let mut short = short;
        assert_eq!(inset_path(&ring, 1.0, &mut short), Err(limit));
    }
    // Each square's path bulges into the neck's mouth: two 30° arcs of
    // radius 1 round the mouth's corners replace 1 mm of the straight side.
    let want = 31.0 + std::f64::consts::FRAC_PI_3;
    for l in &loops {
        assert!(
            (loop_length(l) - want).abs() < 0.01,
            "{} vs {want}",
            loop_length(l)
        );
        assert_at_inset(&ring, l, 1.0, 0.002);
    }
    // A neck wide enough passes: one loop.
    let wide: Vec<P> = ring
        .iter()
        .map(|&(x, y)| {
            if y == 4.5 {
                (x, 3.0)
            } else if y == 5.5 {
                (x, 7.0)
            } else {
                (x, y)
            }
        })
        .collect();
    let loops = inset_loops(&wide, 1.0);
    assert_eq!(loops.len(), 1, "{loops:?}");
    assert_at_inset(&wide, &loops[0], 1.0, 0.002);
}

/// The loop segments a via looks at give the same nearest loop, length and
/// distance as projecting it onto every loop, for every point within reach.
#[test]
fn a_via_finds_its_nearest_loop_among_the_segments_round_it() {
    let ring = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 4.5),
        (15.0, 4.5),
        (15.0, 0.0),
        (25.0, 0.0),
        (25.0, 10.0),
        (15.0, 10.0),
        (15.0, 5.5),
        (10.0, 5.5),
        (10.0, 10.0),
        (0.0, 10.0),
    ];
    let paths: Vec<LoopPath> = inset_loops(&ring, 1.0)
        .into_iter()
        .map(LoopPath::new)
        .collect();
    assert_eq!(paths.len(), 2);
    for reach in [0.3, 1.0, 2.5] {
        let segments = LoopSegments::new(&paths, reach);
        let (mut near, mut far) = (0, 0);
        for ix in -10..=270 {
            for iy in -10..=110 {
                let p = (ix as f64 * 0.1 + 0.013, iy as f64 * 0.1 + 0.007);
                let scan = paths
                    .iter()
                    .enumerate()
                    .map(|(l, path)| {
                        let (s, off) = path.project(p);
                        (l, s, off)
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2))
                    .filter(|&(_, _, off)| off < reach);
                assert_eq!(segments.nearest(&paths, p, reach), scan, "{p:?} at {reach}");
                if scan.is_some() {
                    near += 1;
                } else {
                    far += 1;
                }
            }
        }
        assert!(near > 1000 && far > 1000, "{near} near, {far} far");
    }
}

/// Every limit of the inset path is answered as plan_blocked, naming it.
#[test]
fn each_inset_limit_is_plan_blocked() {
    for (limit, part) in [
        (InsetLimit::Pieces(250_000), "250000 pieces"),
        (InsetLimit::Tests, "more than 4000000 comparisons"),
        (InsetLimit::Cuts, "more than 200000 times"),
    ] {
        let result = inset_limit_refusal(limit, 0.81);
        let body = serde_json::to_value(&result).unwrap();
        let text = body["content"][0]["text"].as_str().unwrap();
        let answer: Value = serde_json::from_str(text).unwrap();
        assert_eq!(answer["error"]["kind"], "plan_blocked", "{answer:#}");
        assert!(
            format!("{}", answer["error"]).contains(part),
            "{part}: {answer:#}"
        );
    }
}

#[test]
fn a_ring_too_small_has_no_path() {
    let ring = vec![(0.0, 0.0), (1.5, 0.0), (1.5, 1.5), (0.0, 1.5)];
    assert!(inset_loops(&ring, 1.0).is_empty());
}

#[test]
fn stretches_take_shifted_positions_round_the_loop() {
    // On a loop of 100: one position shifted back past the start, one
    // forward past the end.
    let stretches = loop_stretches(&[-0.5, 30.0, 100.3, 60.0], 100.0);
    let lengths: Vec<f64> = stretches.iter().map(|(a, b)| b - a).collect();
    let expect = [29.7, 30.0, 39.5, 0.8];
    for (got, want) in lengths.iter().zip(expect) {
        assert!((got - want).abs() < 1e-9, "{lengths:?}");
    }
    assert!((lengths.iter().sum::<f64>() - 100.0).abs() < 1e-9);
    assert_eq!(loop_stretches(&[], 100.0), [(0.0, 100.0)]);
}

#[test]
fn path_pieces_that_do_not_close_are_counted() {
    let square = [
        ((0.0, 0.0), (10.0, 0.0)),
        ((10.0, 0.0), (10.0, 10.0)),
        ((10.0, 10.0), (0.0, 10.0)),
        ((0.0, 10.0), (0.0, 0.0)),
    ];
    let (loops, open) = chain_pieces(&square);
    assert_eq!((loops.len(), open), (1, 0));
    let (loops, open) = chain_pieces(&square[..3]);
    assert_eq!((loops.len(), open), (0, 1));
}

#[test]
fn outline_pieces_join_within_kicads_tolerance() {
    let piece = |a: P, b: P| Edge { a, b, sag: 0.0 };
    // A 5 µm gap at one corner joins, as KiCad joins it.
    let joined = [
        piece((0.0, 0.0), (10.0, 0.0)),
        piece((10.0, 0.0), (10.0, 10.0)),
        piece((10.0, 10.0), (0.0, 10.0)),
        piece((0.0, 10.0), (0.0, 0.005)),
    ];
    assert_eq!(ring_of(&joined).len(), 4);
    // A 20 µm gap does not: no ring, one open chain of four pieces.
    let open = [
        piece((0.0, 0.0), (10.0, 0.0)),
        piece((10.0, 0.0), (10.0, 10.0)),
        piece((10.0, 10.0), (0.0, 10.0)),
        piece((0.0, 10.0), (0.0, 0.02)),
    ];
    let (rings, _, left) = chain_rings(&open);
    assert!(rings.is_empty());
    assert_eq!(left, 1);
    // Pieces drawn either way round join.
    let mixed = [
        piece((10.0, 0.0), (0.0, 0.0)),
        piece((10.0, 0.0), (10.0, 10.0)),
        piece((0.0, 10.0), (10.0, 10.0)),
        piece((0.0, 10.0), (0.0, 0.0)),
    ];
    assert_eq!(ring_of(&mixed).len(), 4);
}

/// Crossings are counted up to a bound: 150 cut-outs across one outline
/// count as 100 pairs.
#[test]
fn crossings_are_counted_up_to_a_bound() {
    let square = |x0: f64, y0: f64, side: f64| {
        vec![
            (x0, y0),
            (x0 + side, y0),
            (x0 + side, y0 + side),
            (x0, y0 + side),
        ]
    };
    let mut rings = vec![square(0.0, 0.0, 1000.0)];
    rings.extend((0..150).map(|k| square(5.0 * k as f64 + 1.0, -1.0, 2.0)));
    assert_eq!(
        ring_crossings(&rings, &[], DEFAULT_MAX_ERROR),
        Ok((0, MAX_CROSSINGS_COUNTED))
    );
    assert_eq!(
        ring_crossings(&rings[..11], &[], DEFAULT_MAX_ERROR),
        Ok((0, 10))
    );
}

/// The gap between two segments: 0 where they cross, meet at an end, touch
/// with an end inside the other, or overlap along a side.
#[test]
fn segments_that_meet_anywhere_have_no_gap() {
    let o = (0.0, 0.0);
    let x = (4.0, 0.0);
    for (case, (c, d), gap) in [
        ("across", ((2.0, -1.0), (2.0, 1.0)), 0.0),
        ("end to end", ((4.0, 0.0), (5.0, 3.0)), 0.0),
        ("end inside", ((2.0, 0.0), (2.0, 3.0)), 0.0),
        ("overlapping side", ((3.0, 0.0), (6.0, 0.0)), 0.0),
        ("parallel apart", ((0.0, 0.5), (4.0, 0.5)), 0.5),
        ("in line apart", ((5.0, 0.0), (6.0, 0.0)), 1.0),
        ("beside an end", ((5.0, -1.0), (5.0, 1.0)), 1.0),
        ("an end beside the middle", ((1.0, 0.5), (1.0, 3.0)), 0.5),
    ] {
        assert!((segment_gap(o, x, c, d) - gap).abs() < 1e-12, "{case}");
        assert!((segment_gap(c, d, o, x) - gap).abs() < 1e-12, "{case}");
    }
}

/// Two rings that meet only at a vertex, or along part of a side, are a pair;
/// a ring that only comes near another is not. Within one ring a touch at a
/// segment's end is still no crossing, as for KiCad.
/// A piece of a curve meets another ring within its chord error plus
/// KiCad's `max_error`: CodeRabbit's radius-5 circle at the origin touches
/// the first side of the polygon at (3, 4), between its chords' vertices.
/// 1.5 µm clear still meets (KiCad's DRC: `invalid_outline`), 10 µm clear
/// does not, unless the project's `max_error` is 20 µm.
#[test]
fn a_curve_meets_a_ring_within_kicads_max_error() {
    let polygon = chain_edges(
        &[(-25.0, 25.0), (55.0, -35.0), (-5.0, -115.0), (-85.0, -55.0)],
        true,
        0.0,
    );
    let pairs = |r: f64, max_error: f64| {
        let mut edges = polygon.clone();
        edges.extend(circle_edges((0.0, 0.0), r));
        let (rings, sags, open) = chain_rings(&edges);
        assert_eq!((rings.len(), open), (2, 0));
        ring_crossings(&rings, &sags, max_error).unwrap().1
    };
    assert_eq!(pairs(5.0, DEFAULT_MAX_ERROR), 1, "touching");
    assert_eq!(pairs(4.9985, DEFAULT_MAX_ERROR), 1, "1.5 µm clear");
    assert_eq!(pairs(4.99, DEFAULT_MAX_ERROR), 0, "10 µm clear");
    assert_eq!(pairs(4.99, 0.02), 1, "10 µm clear, max_error 20 µm");
    assert_eq!(pairs(4.0, 0.02), 0, "1 mm clear");
    // The chords alone come no nearer than the old 0.5 nm contact.
    let (rings, _, _) = chain_rings(&{
        let mut edges = polygon.clone();
        edges.extend(circle_edges((0.0, 0.0), 5.0));
        edges
    });
    assert_eq!(ring_crossings(&rings, &[], DEFAULT_MAX_ERROR), Ok((0, 0)));

    // Across a boundary of the 0.5 mm search cells (x = 10): a curved side
    // at x = 9.9995 and a straight one at x = 10.0005, 1 µm apart, still meet.
    // Their corners are apart, so the chaining keeps them two rings.
    let square = |x0: f64, x1: f64, y0: f64, y1: f64, sag: f64| {
        chain_edges(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], true, sag)
    };
    let mut edges = square(9.0, 9.9995, 1.0, 2.0, ARC_TOLERANCE_MM);
    edges.extend(square(10.0005, 11.0, 1.2, 1.8, 0.0));
    let (rings, sags, open) = chain_rings(&edges);
    assert_eq!((rings.len(), open), (2, 0));
    assert_eq!(ring_crossings(&rings, &sags, DEFAULT_MAX_ERROR), Ok((0, 1)));
}

/// A polygon arc too long for [`MAX_ARC_CHORDS`] chords within the arc
/// tolerance keeps its own, larger chord error (CodeRabbit 4978105495): a
/// `gr_poly` arc of radius 1000 mm over 330° is 1024 chords about 0.004 mm
/// inside it. A square whose side touches the true arc at a chord's middle
/// meets that ring even with the least `max_error` KiCad takes.
#[test]
fn a_polygon_arc_beyond_the_chord_cap_keeps_its_chord_error() {
    // Closed by a small arc after the large one: the polygon takes the
    // larger chord error of the two.
    let arc = "(gr_poly (pts (arc (start 965.9258263 258.8190451) (mid -1000 0) \
               (end 965.9258263 -258.8190451)) (arc (start 965.9258263 -258.8190451) \
               (mid 980 0) (end 965.9258263 258.8190451))) (fill no))";
    let model = saved_model(&with_items(&[arc]), "GND").unwrap();
    let widest = model
        .edges
        .iter()
        .max_by(|a, b| a.sag.total_cmp(&b.sag))
        .unwrap();
    assert!(widest.sag > 0.003, "{widest:?}");
    // The chord nearest (-1000, 0), and the arc's point over its middle.
    let chord = model
        .edges
        .iter()
        .min_by(|a, b| {
            let d = |e: &Edge| {
                dist(
                    ((e.a.0 + e.b.0) / 2.0, (e.a.1 + e.b.1) / 2.0),
                    (-1000.0, 0.0),
                )
            };
            d(a).total_cmp(&d(b))
        })
        .unwrap();
    let mid = ((chord.a.0 + chord.b.0) / 2.0, (chord.a.1 + chord.b.1) / 2.0);
    let length = mid.0.hypot(mid.1);
    let u = (mid.0 / length, mid.1 / length);
    let t = (-u.1, u.0);
    let at = (1000.0 * u.0, 1000.0 * u.1);
    let corner = |s: f64, r: f64| (at.0 + s * t.0 + r * u.0, at.1 + s * t.1 + r * u.1);
    let square = vec![
        corner(-0.5, 0.0),
        corner(0.5, 0.0),
        corner(0.5, 1.0),
        corner(-0.5, 1.0),
    ];
    let (mut rings, mut sags, open) = chain_rings(&model.edges);
    assert_eq!(open, 0);
    rings.push(square);
    sags.push(vec![0.0; 4]);
    assert_eq!(
        ring_crossings(&rings, &sags, 0.0001).map(|(_, pairs)| pairs),
        Ok(1)
    );
    assert_eq!(polygon_sag(None), 0.0);
    assert_eq!(polygon_sag(Some(0.0002)), ARC_TOLERANCE_MM);
}

/// The project's `rules.max_error` is read as KiCad reads it: a value outside
/// 0.0001 to 1 mm is KiCad's default, 0.005 mm.
#[test]
fn max_error_is_read_from_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("b.kicad_pcb");
    let max_error = |value: Option<Value>| {
        let project = board.with_extension("kicad_pro");
        let _ = std::fs::remove_file(&project);
        if let Some(value) = value {
            let settings =
                json!({ "board": { "design_settings": { "rules": { "max_error": value } } } });
            std::fs::write(&project, settings.to_string()).unwrap();
        }
        Rules::load(&board).unwrap().unwrap().max_error
    };
    assert_eq!(max_error(None), DEFAULT_MAX_ERROR);
    assert_eq!(max_error(Some(json!(0.02))), 0.02);
    assert_eq!(max_error(Some(json!(0.0001))), 0.0001);
    assert_eq!(max_error(Some(json!(0.00005))), DEFAULT_MAX_ERROR);
    assert_eq!(max_error(Some(json!(2.0))), DEFAULT_MAX_ERROR);
    assert_eq!(max_error(Some(json!("x"))), DEFAULT_MAX_ERROR);
}

#[test]
fn rings_that_touch_count_as_a_pair() {
    let outline = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    let at_a_vertex = vec![(10.0, 5.0), (6.0, 4.0), (6.0, 6.0)];
    let along_a_side = vec![(10.0, 4.0), (10.0, 6.0), (8.0, 6.0), (8.0, 4.0)];
    let near = vec![(9.99, 4.0), (9.99, 6.0), (8.0, 6.0), (8.0, 4.0)];
    assert_eq!(
        ring_crossings(&[outline.clone(), at_a_vertex], &[], DEFAULT_MAX_ERROR),
        Ok((0, 1))
    );
    assert_eq!(
        ring_crossings(&[outline.clone(), along_a_side], &[], DEFAULT_MAX_ERROR),
        Ok((0, 1))
    );
    assert_eq!(
        ring_crossings(&[outline.clone(), near], &[], DEFAULT_MAX_ERROR),
        Ok((0, 0))
    );
    // KiCad's points are whole nanometres: rings 1 nm apart do not meet,
    // 0.4 nm is the same point.
    let apart = |gap: f64| {
        vec![
            (10.0 + gap, 4.0),
            (12.0, 4.0),
            (12.0, 6.0),
            (10.0 + gap, 6.0),
        ]
    };
    assert_eq!(
        ring_crossings(&[outline.clone(), apart(1e-6)], &[], DEFAULT_MAX_ERROR),
        Ok((0, 0))
    );
    assert_eq!(
        ring_crossings(&[outline.clone(), apart(0.6e-6)], &[], DEFAULT_MAX_ERROR),
        Ok((0, 0))
    );
    assert_eq!(
        ring_crossings(&[outline.clone(), apart(0.4e-6)], &[], DEFAULT_MAX_ERROR),
        Ok((0, 1))
    );
    // A figure eight touching itself at (5, 5): one ring, no crossing.
    let eight = vec![
        (0.0, 0.0),
        (5.0, 5.0),
        (10.0, 0.0),
        (10.0, 10.0),
        (5.0, 5.0),
        (0.0, 10.0),
    ];
    assert_eq!(ring_crossings(&[eight], &[], DEFAULT_MAX_ERROR), Ok((0, 0)));
}

#[test]
fn a_ring_inside_an_outline_is_a_cutout() {
    let mut edges = rect_edges((0.0, 0.0), (20.0, 20.0), 0.0);
    edges.extend(circle_edges((10.0, 10.0), 2.0));
    edges.extend(
        rect_edges((8.0, 8.0), (12.0, 12.0), 0.0)
            .into_iter()
            .map(|e| Edge {
                // A board drawn inside the circle's cut-out is an outline again.
                a: (10.0 + (e.a.0 - 10.0) / 4.0, 10.0 + (e.a.1 - 10.0) / 4.0),
                b: (10.0 + (e.b.0 - 10.0) / 4.0, 10.0 + (e.b.1 - 10.0) / 4.0),
                sag: 0.0,
            }),
    );
    let (rings, _, open) = chain_rings(&edges);
    assert_eq!((rings.len(), open), (3, 0));
    let roles = outline_roles(&rings);
    let mut by_size: Vec<(f64, bool)> = rings
        .iter()
        .zip(&roles)
        .map(|(r, &o)| (ring_signed_area(r).abs(), o))
        .collect();
    by_size.sort_by(|a, b| b.0.total_cmp(&a.0));
    assert_eq!(
        by_size.iter().map(|(_, o)| *o).collect::<Vec<_>>(),
        [true, false, true]
    );
    let bands = BandIndex::new(&rings);
    assert!(on_board(&bands, (1.0, 1.0)));
    assert!(!on_board(&bands, (10.0, 11.5)));
    assert!(on_board(&bands, (10.0, 10.0)));
}

#[test]
fn a_path_starts_at_its_top_left_point_and_runs_clockwise_on_screen() {
    let loops = inset_loops(&[(0.0, 0.0), (0.0, 10.0), (10.0, 10.0), (10.0, 0.0)], 1.0);
    let path = LoopPath::new(loops[0].clone());
    assert_eq!(path.points[0], (1.0, 1.0));
    // y points down: clockwise on screen goes right along the top first.
    assert_eq!(path.at(2.0), (3.0, 1.0));
    assert_eq!(path.at(8.0 + 2.0), (9.0, 3.0));
    // Round the loop.
    assert_eq!(path.at(32.0 + 2.0), (3.0, 1.0));
    assert_eq!(path.at(-2.0), (1.0, 3.0));
}
