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
    let at = text.find("\n\t(zone\n").unwrap() + 1;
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
        json!({ "outline_count": 1, "cutout_count": 1, "open_chain_count": 0 })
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

/// At a spacing below twice the largest shift, a via shifted on the first
/// plan stands more than half the spacing from its position; planning again
/// still finds it, and each existing via stands in for one position only.
#[tokio::test]
async fn planning_again_at_a_small_spacing_adds_nothing() {
    let arguments = json!({ "spacing_mm": 2.5 });
    let (_dir, _board, first) = fence(FIXTURE, arguments.clone()).await;
    assert_eq!(first["status"], "planned", "{first:#}");
    let far = first["shifted"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["shift_mm"].as_f64().unwrap().abs() > 1.25)
        .count();
    assert!(far > 0, "a shift beyond half the spacing: {first:#}");
    let stitched = with_plan(FIXTURE, &first["plan"]);
    let (_dir, _board, again) = fence(&stitched, arguments).await;
    assert_eq!(again["planned_count"], 0, "{again:#}");
    assert_eq!(again["status"], "already_stitched", "{again:#}");
    // Every via of the first plan stands in for a position again. Which
    // position a via shifted beyond half the spacing covers may differ from
    // the first plan, so the dropped ones are compared by count.
    assert_eq!(
        again["existing_count"].as_u64().unwrap(),
        first["planned_count"].as_u64().unwrap() + first["existing_count"].as_u64().unwrap(),
        "{again:#}"
    );
    assert_eq!(again["dropped_count"], first["dropped_count"], "{again:#}");
    let vias: Vec<P> = again["existing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| point(&e["via"]))
        .collect();
    for (i, a) in vias.iter().enumerate() {
        assert!(
            !vias[i + 1..].contains(a),
            "{a:?} covers two positions: {again:#}"
        );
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
    // With 10 mm to search, the positions in the rule area find clear sites
    // past its ends, where the vias beside it already stand: each keeps
    // spacing_mm / 2 from every planned via.
    let (_dir, _board, body) = fence(FIXTURE, json!({ "max_shift_mm": 10.0 })).await;
    let vias: Vec<P> = body["plan"]["vias"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| point(&v["position"]))
        .collect();
    let shifted = indices(&body, "shifted");
    assert!(shifted.contains(&29) || shifted.contains(&30), "{body:#}");
    for (i, a) in vias.iter().enumerate() {
        for b in &vias[i + 1..] {
            assert!(dist(*a, *b) >= 2.5, "{a:?} and {b:?}: {body:#}");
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
        json!({ "outline_count": 1, "cutout_count": 1, "open_chain_count": 1 })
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
            json!({ "spacing_mm": 0.5 }),
            "spacing_mm",
            "less than the via diameter",
        ),
        (
            json!({ "spacing_mm": 5, "inset_mm": 0.8 }),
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
    let errors = |report: &crate::tools::cli::DrcReport| -> Vec<String> {
        report
            .violations
            .iter()
            .filter(|v| v.severity == "error")
            .map(|v| {
                let items: Vec<&str> = v.items.iter().map(|i| i.description.as_str()).collect();
                format!("{}: {}", v.rule, items.join(" / "))
            })
            .collect()
    };
    let (_dir, board, body) = fence(FIXTURE, json!({})).await;
    let before = crate::tools::cli::run_drc(&cli, &board, false)
        .await
        .unwrap();
    assert!(errors(&before).is_empty(), "{:#?}", errors(&before));

    let stitched = with_plan(FIXTURE, &body["plan"]);
    std::fs::write(&board, &stitched).unwrap();
    let after = crate::tools::cli::run_drc(&cli, &board, false)
        .await
        .unwrap();
    assert!(errors(&after).is_empty(), "{:#?}", errors(&after));

    // The control: 0.1 mm from J2's pad, and 0.79 mm from the top edge.
    let bad = json!({ "vias": [
        { "position": { "x": 137.296, "y": 51.3 }, "size": 0.6, "drill": 0.3, "net": "GND" },
        { "position": { "x": 145.0, "y": 50.79 }, "size": 0.6, "drill": 0.3, "net": "GND" },
    ]});
    std::fs::write(&board, with_plan(&stitched, &bad)).unwrap();
    let control = crate::tools::cli::run_drc(&cli, &board, false)
        .await
        .unwrap();
    let found = errors(&control);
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
}

fn loop_length(points: &[P]) -> f64 {
    LoopPath::new(points.to_vec()).length
}

/// The closed loops of the inset path, asserting that every chain closes.
fn inset_loops(ring: &[P], d: f64) -> Vec<Vec<P>> {
    let (loops, open) = inset_path(ring, d);
    assert_eq!(open, 0, "an inset chain did not close");
    loops
}

fn ring_of(edges: &[Edge]) -> Vec<P> {
    let (rings, open) = chain_rings(edges);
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
    let (rings, left) = chain_rings(&open);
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
    let (rings, open) = chain_rings(&edges);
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
    assert!(on_board(&rings, (1.0, 1.0)));
    assert!(!on_board(&rings, (10.0, 11.5)));
    assert!(on_board(&rings, (10.0, 10.0)));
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
