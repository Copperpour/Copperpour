use super::*;
use crate::mcp::error::extract_error_kind;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::proto::kiapi::board::types::{zone::Settings as ZoneSettings, Zone};
use copperpour_ipc::proto::kiapi::common::commands as cmd;
use copperpour_ipc::proto::kiapi::common::types::{ItemRequestStatus, Kiid};
use prost::Message;
use std::sync::{Arc, Mutex};

/// KiCad 10.0.6's own board with three rule areas (see its README).
const RULE_AREAS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.kicad_pcb");
/// A board in KiCad 8's format (20240108).
const LEGACY: &str = include_str!("../../../copperpour-core/tests/fixtures/test.kicad_pcb");

fn board_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, content).unwrap();
    (dir, board)
}

fn body(result: &CallToolResult) -> Value {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
        }
        other => panic!("expected text content, got {other:?}"),
    }
}

async fn call(args: Value, ctx: &ToolContext<impl crate::tools::ContextFlavor>) -> CallToolResult {
    handle_add_fastener_keepouts(&args, ctx).await.unwrap()
}

fn file_ctx() -> ToolContext {
    ctx_talking_to(String::new())
}

fn request(board: &Path) -> Value {
    json!({
        "board": board,
        "centers": [{"x": 120.0, "y": 60.0}, {"x": 90.1234, "y": 35.0, "name": "SCREW_B"}],
        "fastener": "iso7045_m2",
        "clearance_mm": 0.3,
        "layers": ["B.Cu"],
    })
}

async fn apply(
    mut args: Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> (Value, CallToolResult) {
    let plan = body(&call(args.clone(), ctx).await);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    (plan, call(args, ctx).await)
}

/// Independent of `measure`: the signed distance of `c` from each edge's
/// line, positive on the side the polygon winds round.
fn edge_line_distances(points: &[(i64, i64)], c: (f64, f64)) -> Vec<f64> {
    (0..points.len())
        .map(|i| {
            let (ax, ay) = (points[i].0 as f64, points[i].1 as f64);
            let q = points[(i + 1) % points.len()];
            let (bx, by) = (q.0 as f64, q.1 as f64);
            let cross = (bx - ax) * (c.1 - ay) - (by - ay) * (c.0 - ax);
            cross / (bx - ax).hypot(by - ay)
        })
        .collect()
}

#[test]
fn the_polygon_never_cuts_into_the_circle_and_keeps_within_the_error() {
    for (center, radius_mm, error_mm) in [
        ((0, 0), 2.3, 0.005),
        ((204_781_000, 148_287_000), 2.3, 0.002),
        ((90_123_456, -35_000_001), 0.25, 0.005),
        ((1_000_500, 2_000_500), 10.0, 0.01),
        ((-7_777_777, 3_333_333), 4.5, 0.5),
    ] {
        let radius = radius_mm * 1e6;
        let polygon = circle_polygon(center, radius, error_mm * 1e6).expect("a polygon");
        let c = (center.0 as f64, center.1 as f64);
        // Every edge's line has the whole circle on one side, the same side
        // for every edge, so the convex polygon holds the disc.
        for distance in edge_line_distances(&polygon.points_nm, c) {
            assert!(
                distance >= radius,
                "an edge comes {distance} nm from the centre, inside {radius}"
            );
        }
        for &(x, y) in &polygon.points_nm {
            assert_eq!(x % 1_000, 0, "vertex off the micrometre grid");
            assert_eq!(y % 1_000, 0, "vertex off the micrometre grid");
            let out = (x as f64 - c.0).hypot(y as f64 - c.1) - radius;
            assert!(
                out <= error_mm * 1e6,
                "vertex {out} nm outside, over the error"
            );
        }
        assert!(polygon.points_nm.len() >= MIN_VERTICES);
    }
}

#[test]
fn a_tighter_error_takes_more_vertices() {
    let coarse = circle_polygon((0, 0), 2.3e6, 0.0287e6).unwrap();
    let fine = circle_polygon((0, 0), 2.3e6, 0.005e6).unwrap();
    // A regular n-gon round a circle of radius r stands r(sec(pi/n) - 1)
    // outside it at the vertices: 0.0287 mm takes 20 vertices at r = 2.3 mm,
    // and the micrometre grid's 1 um allowance may cost one more.
    assert!(
        (20..=21).contains(&coarse.points_nm.len()),
        "{}",
        coarse.points_nm.len()
    );
    assert!(fine.points_nm.len() > coarse.points_nm.len());
    assert!(circle_polygon((0, 0), 50e6, 0.0015e6).is_none());
}

#[test]
fn fastener_sizes_are_the_standards_maxima() {
    // ISO 7045 dk max, ISO 4762 knurled dk max, ISO 7089 d2: every size, so
    // a changed, missing or extra entry fails.
    let expected = [
        ("iso7045_m2", 4.0),
        ("iso7045_m2_5", 5.0),
        ("iso7045_m3", 5.6),
        ("iso7045_m4", 8.0),
        ("iso4762_m2", 3.98),
        ("iso4762_m2_5", 4.68),
        ("iso4762_m3", 5.68),
        ("iso4762_m4", 7.22),
        ("iso7089_m2", 5.0),
        ("iso7089_m2_5", 6.0),
        ("iso7089_m3", 7.0),
        ("iso7089_m4", 9.0),
    ];
    let actual: Vec<(&str, f64)> = FASTENERS.iter().map(|f| (f.id, f.diameter_mm)).collect();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn a_dry_run_returns_the_plan_and_writes_nothing() {
    let (_dir, board) = board_file(RULE_AREAS);
    let result = call(request(&board), &file_ctx()).await;
    assert!(!result.is_error, "{}", body(&result));
    let plan = body(&result);
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["source"], "file");
    assert_eq!(plan["count"], 2);
    assert_eq!(plan["circle"]["radius_mm"], 2.3);
    assert_eq!(plan["circle"]["fastener"]["diameter_mm"], 4.0);
    assert_eq!(plan["keepouts"][0]["name"], "KEEPOUT_1");
    assert_eq!(plan["keepouts"][1]["name"], "SCREW_B");
    assert!(plan["achieved_max_error_mm"].as_f64().unwrap() <= 0.005);
    assert!(plan["plan_revision"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), RULE_AREAS);
}

/// The block's shape with what varies between rule areas left out.
fn shape(node: &SexpNode) -> Value {
    match node {
        SexpNode::List(children) => {
            let head = node.head().unwrap_or_default();
            if matches!(
                head,
                "uuid" | "name" | "pts" | "layer" | "layers" | "keepout"
            ) {
                return json!(head);
            }
            json!(children.iter().map(shape).collect::<Vec<_>>())
        }
        other => json!(other.as_str()),
    }
}

fn zone_named<'a>(tree: &'a SexpNode, name: &str) -> &'a SexpNode {
    tree.children()
        .unwrap()
        .iter()
        .find(|c| c.head() == Some("zone") && c.find_str("name") == Some(name))
        .unwrap_or_else(|| panic!("no zone {name}"))
}

fn keepout_value<'a>(zone: &'a SexpNode, tag: &str) -> Option<&'a str> {
    zone.find("keepout")?.find(tag)?.get(1)?.as_str()
}

#[tokio::test]
async fn an_apply_writes_rule_areas_shaped_as_kicad_writes_them() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["layers"] = json!(["F.Cu", "B.Cu"]);
    let (_, applied) = apply(args, &file_ctx()).await;
    assert!(!applied.is_error, "{}", body(&applied));
    let answer = body(&applied);
    assert_eq!(answer["readback_verified"], true);
    assert_eq!(answer["uuids"].as_array().unwrap().len(), 2);

    let written = std::fs::read_to_string(&board).unwrap();
    let tree = parse_sexp(&written).unwrap();
    let ours = zone_named(&tree, "SCREW_B");
    // KiCad's own two-layer rule area in the same file.
    let kicads = zone_named(&tree, "antenna_keepout");
    assert_eq!(shape(ours), shape(kicads));
    let layers: Vec<&str> = ours
        .find("layers")
        .unwrap()
        .children()
        .unwrap()
        .iter()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .collect();
    assert_eq!(layers, ["F.Cu", "B.Cu"]);
    assert_eq!(keepout_value(ours, "tracks"), Some("not_allowed"));
    assert_eq!(keepout_value(ours, "vias"), Some("not_allowed"));
    assert_eq!(keepout_value(ours, "copperpour"), Some("not_allowed"));
    assert_eq!(keepout_value(ours, "pads"), Some("allowed"));
    assert_eq!(keepout_value(ours, "footprints"), Some("allowed"));
    // KiCad's keep-out node lists the same flags in the same order.
    let tags = |zone: &SexpNode| -> Vec<String> {
        zone.find("keepout").unwrap().children().unwrap()[1..]
            .iter()
            .filter_map(|n| n.head().map(str::to_string))
            .collect()
    };
    assert_eq!(tags(ours), tags(kicads));
    // What was on the board is still there, unchanged.
    let kept = &RULE_AREAS[..RULE_AREAS.rfind(')').unwrap()];
    assert!(written.starts_with(kept.trim_end()));
    let zones = super::super::pcb_board_zones::zone_names(&written).unwrap();
    assert_eq!(zones.len(), 5, "{zones:?}");
}

#[tokio::test]
async fn one_layer_is_written_as_kicad_writes_one_layer() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["layers"] = json!(["F.Cu"]);
    assert!(!apply(args, &file_ctx()).await.1.is_error);
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let ours = zone_named(&tree, "KEEPOUT_1");
    let kicads = zone_named(&tree, "wire_block");
    assert_eq!(shape(ours), shape(kicads));
    assert_eq!(ours.find_str("layer"), Some("F.Cu"));
}

#[tokio::test]
async fn caller_flags_are_written() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["keepout_tracks"] = json!(false);
    args["keepout_copper_pours"] = json!(false);
    args["keepout_pads"] = json!(true);
    args["keepout_footprints"] = json!(true);
    assert!(!apply(args, &file_ctx()).await.1.is_error);
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let ours = zone_named(&tree, "SCREW_B");
    assert_eq!(keepout_value(ours, "tracks"), Some("allowed"));
    assert_eq!(keepout_value(ours, "vias"), Some("not_allowed"));
    assert_eq!(keepout_value(ours, "copperpour"), Some("allowed"));
    assert_eq!(keepout_value(ours, "pads"), Some("not_allowed"));
    assert_eq!(keepout_value(ours, "footprints"), Some("not_allowed"));
}

#[tokio::test]
async fn an_apply_needs_the_dry_runs_revision() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    let result = call(args, &file_ctx()).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), RULE_AREAS);
}

#[tokio::test]
async fn a_stale_revision_writes_nothing() {
    let (_dir, board) = board_file(RULE_AREAS);
    let ctx = file_ctx();
    let plan = body(&call(request(&board), &ctx).await);
    let moved = RULE_AREAS.replace("(xy 106 52)", "(xy 106 51)");
    assert_ne!(moved, RULE_AREAS);
    std::fs::write(&board, &moved).unwrap();
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = call(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), moved);
}

#[tokio::test]
async fn a_name_already_on_the_board_is_refused() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["centers"][1]["name"] = json!("wire_block");
    let result = call(args, &file_ctx()).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert!(body(&result).to_string().contains("wire_block"));
}

#[tokio::test]
async fn a_name_given_twice_is_refused() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["centers"][0]["name"] = json!("SCREW_B");
    let result = call(args, &file_ctx()).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
}

#[tokio::test]
async fn a_layer_the_board_lacks_is_refused() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["layers"] = json!(["In5.Cu"]);
    let result = call(args, &file_ctx()).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
    assert!(body(&result).to_string().contains("In5.Cu"));
}

#[tokio::test]
async fn diameter_and_fastener_are_exclusive() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["diameter_mm"] = json!(4.0);
    let result = call(args, &file_ctx()).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("invalid_argument")
    );
}

#[tokio::test]
async fn a_board_older_than_kicad_10_is_not_written() {
    let (_dir, board) = board_file(LEGACY);
    let result = call(request(&board), &file_ctx()).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("plan_blocked"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), LEGACY);
}

#[test]
fn a_misspelt_argument_is_refused_by_the_served_schema() {
    let tool = tool::<crate::tools::Standalone>();
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    assert!(tool.input_validator.is_valid(&args));
    args["keepout_track"] = json!(true);
    assert!(!tool.input_validator.is_valid(&args));
}

// ─── Live board ───────────────────────────────────────────────────────────────

#[derive(Default)]
struct Kicad {
    committed: Vec<Zone>,
    staged: Vec<Zone>,
    commands: Vec<String>,
    /// The board text KiCad serialises.
    snapshot: String,
    /// Model an edit made while the commit is open.
    change_snapshot_inside_commit: bool,
    alter_readback_vertex: bool,
    refuse_creation: bool,
    /// Model a refill that loses the second committed keep-out: the zone
    /// inventory read after `RefillZones` leaves it out.
    drop_after_refill: bool,
}

fn any<M: Message>(message: &M, url: &str) -> Option<prost_types::Any> {
    Some(builders::pack_any(message, url))
}

fn spawn_kicad(board: &Path, state: Arc<Mutex<Kicad>>) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board, move |command| {
        let name = command
            .type_url
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_string();
        let mut st = state.lock().unwrap();
        st.commands.push(name.clone());
        match name.as_str() {
            "SaveDocumentToString" => {
                let asked = cmd::SaveDocumentToString::decode(command.value.as_slice()).unwrap();
                if st.change_snapshot_inside_commit
                    && st.commands.iter().any(|c| c == "BeginCommit")
                {
                    st.snapshot = st.snapshot.replace("(xy 106 52)", "(xy 106 51)");
                }
                any(
                    &cmd::SavedDocumentResponse {
                        document: asked.document,
                        contents: st.snapshot.clone(),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                )
            }
            "BeginCommit" => any(
                &cmd::BeginCommitResponse {
                    id: Some(Kiid {
                        value: "commit-1".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            ),
            "EndCommit" => {
                let end = cmd::EndCommit::decode(command.value.as_slice()).unwrap();
                if end.action == cmd::CommitAction::CmaCommit as i32 {
                    st.commands.push("EndCommit:commit".to_string());
                    let staged = std::mem::take(&mut st.staged);
                    st.committed.extend(staged);
                } else {
                    st.commands.push("EndCommit:drop".to_string());
                    st.staged.clear();
                }
                any(
                    &cmd::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )
            }
            "CreateItems" => {
                let create = cmd::CreateItems::decode(command.value.as_slice()).unwrap();
                let mut results = Vec::new();
                for item in &create.items {
                    if st.refuse_creation {
                        results.push(cmd::ItemCreationResult {
                            status: Some(cmd::ItemStatus {
                                code: cmd::ItemStatusCode::IscInvalidData as i32,
                                error_message: "simulated".to_string(),
                            }),
                            item: None,
                        });
                        continue;
                    }
                    let mut zone = Zone::decode(item.value.as_slice()).unwrap();
                    let id = format!("aaaaaaaa-0000-0000-0000-{:012}", st.staged.len() + 1);
                    zone.id = Some(Kiid { value: id });
                    results.push(cmd::ItemCreationResult {
                        status: Some(cmd::ItemStatus {
                            code: cmd::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(builders::pack_any(&zone, ZONE_TYPE_URL)),
                    });
                    st.staged.push(zone);
                }
                any(
                    &cmd::CreateItemsResponse {
                        header: None,
                        status: ItemRequestStatus::IrsOk as i32,
                        created_items: results,
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                )
            }
            "GetItemsById" | "GetItems" => {
                use copperpour_ipc::proto::kiapi::common::types::poly_line_node::Geometry;
                let alter = st.alter_readback_vertex && name == "GetItemsById";
                let drop_second = st.drop_after_refill
                    && name == "GetItems"
                    && st.commands.iter().any(|c| c == "RefillZones");
                let items = st
                    .committed
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !(drop_second && *index == 1))
                    .map(|(_, zone)| zone.clone())
                    .map(|mut zone| {
                        if alter {
                            let node = &mut zone.outline.as_mut().unwrap().polygons[0]
                                .outline
                                .as_mut()
                                .unwrap()
                                .nodes[0];
                            if let Some(Geometry::Point(ref mut p)) = node.geometry {
                                p.x_nm -= 1_000;
                            }
                        }
                        builders::pack_any(&zone, ZONE_TYPE_URL)
                    })
                    .collect();
                any(
                    &cmd::GetItemsResponse {
                        header: None,
                        status: ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )
            }
            _ => None,
        }
    })
}

fn live(
    board: &Path,
) -> (
    Arc<Mutex<Kicad>>,
    crate::test_support::MockIpcServer,
    ToolContext,
) {
    let state = Arc::new(Mutex::new(Kicad {
        snapshot: RULE_AREAS.to_string(),
        ..Kicad::default()
    }));
    let server = spawn_kicad(board, state.clone());
    let ctx = ctx_talking_to(server.address().to_string());
    (state, server, ctx)
}

#[tokio::test]
async fn a_live_apply_creates_every_keepout_in_one_commit_and_reads_it_back() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    let (plan, applied) = apply(request(&board), &ctx).await;
    assert_eq!(plan["source"], "ipc", "{plan}");
    assert!(!applied.is_error, "{}", body(&applied));
    let answer = body(&applied);
    assert_eq!(answer["readback_verified"], true);
    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(
        answer["rule_areas"][1]["point_count"],
        plan["keepouts"][1]["vertex_count"]
    );
    let st = state.lock().unwrap();
    assert_eq!(st.committed.len(), 2);
    assert_eq!(
        st.commands
            .iter()
            .filter(|c| *c == "EndCommit:commit")
            .count(),
        1
    );
    let zone = &st.committed[1];
    assert_eq!(zone.name, "SCREW_B");
    let Some(ZoneSettings::RuleAreaSettings(settings)) = &zone.settings else {
        panic!("not a rule area");
    };
    assert!(settings.keepout_tracks && settings.keepout_vias && settings.keepout_copper);
    assert!(!settings.keepout_pads && !settings.keepout_footprints);
    assert!(st.commands.iter().any(|c| c == "RefillZones"));
    // The saved file is KiCad's to write.
    assert_eq!(std::fs::read_to_string(&board).unwrap(), RULE_AREAS);
}

#[tokio::test]
async fn a_live_board_changed_inside_the_commit_drops_it() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    let plan = body(&call(request(&board), &ctx).await);
    state.lock().unwrap().change_snapshot_inside_commit = true;
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = call(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    let st = state.lock().unwrap();
    assert!(st.committed.is_empty());
    assert!(st.commands.iter().any(|c| c == "EndCommit:drop"));
}

#[tokio::test]
async fn a_live_readback_that_differs_is_uncertain() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    let plan = body(&call(request(&board), &ctx).await);
    state.lock().unwrap().alter_readback_vertex = true;
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = call(args, &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain")
    );
}

#[tokio::test]
async fn a_keepout_lost_in_the_refill_is_uncertain() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    state.lock().unwrap().drop_after_refill = true;
    let (_, result) = apply(request(&board), &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("mutation_outcome_uncertain"),
        "{}",
        body(&result)
    );
    let reason = body(&result).to_string();
    assert!(reason.contains("missing after the zone refill"), "{reason}");
    for kiid in [
        "aaaaaaaa-0000-0000-0000-000000000001",
        "aaaaaaaa-0000-0000-0000-000000000002",
    ] {
        assert!(reason.contains(kiid), "{kiid} not named: {reason}");
    }
    assert!(state
        .lock()
        .unwrap()
        .commands
        .iter()
        .any(|c| c == "RefillZones"));
}

#[tokio::test]
async fn a_live_creation_kicad_refuses_writes_nothing() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    let plan = body(&call(request(&board), &ctx).await);
    state.lock().unwrap().refuse_creation = true;
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = call(args, &ctx).await;
    assert_eq!(
        extract_error_kind(&result).as_deref(),
        Some("handler_error")
    );
    let st = state.lock().unwrap();
    assert!(st.committed.is_empty());
    assert!(st.commands.iter().any(|c| c == "EndCommit:drop"));
}

/// KiCad itself loads and saves the board with the keep-outs in it, keeping
/// each one's name, layers, flags and every vertex.
#[tokio::test]
#[ignore = "needs a real kicad-cli on PATH or in KICAD_CLI"]
async fn kicad_keeps_the_written_keepouts() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["layers"] = json!(["*.Cu"]);
    let (_, applied) = apply(args, &file_ctx()).await;
    let applied = body(&applied);
    let ours = std::fs::read_to_string(&board).unwrap();
    let output = std::process::Command::new(&cli)
        .args(["pcb", "upgrade", "--force"])
        .arg(&board)
        .output()
        .expect("kicad-cli runs");
    assert!(output.status.success(), "{output:?}");
    let theirs = std::fs::read_to_string(&board).unwrap();
    let (ours, theirs) = (parse_sexp(&ours).unwrap(), parse_sexp(&theirs).unwrap());
    for uuid in applied["uuids"].as_array().unwrap() {
        let uuid = uuid.as_str().unwrap();
        let written = saved_rule_area(&ours, uuid).unwrap();
        let kept = saved_rule_area(&theirs, uuid).expect("KiCad kept the rule area");
        assert_eq!(kept, written);
        assert_eq!(kept.layers.len(), 4, "{:?}", kept.layers);
    }
}

#[test]
fn a_polygon_inside_the_circle_does_not_hold_it() {
    let r = 2_000_000.0;
    let regular = |radius: f64, n: usize| -> Vec<(i64, i64)> {
        (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                (
                    (radius * a.cos()).round() as i64,
                    (radius * a.sin()).round() as i64,
                )
            })
            .collect()
    };
    // Vertices on the circle: every edge cuts into it.
    assert!(!holds_circle(&regular(r, 8), (0, 0), r));
    // Edges tangent, pushed out by a micrometre: it holds.
    let out = r / (std::f64::consts::PI / 8.0).cos() + 1_000.0;
    assert!(holds_circle(&regular(out, 8), (0, 0), r));
    // Big enough, but round another centre.
    assert!(!holds_circle(&regular(out, 8), (10_000_000, 0), r));
}

#[tokio::test]
async fn a_saved_board_that_reads_back_otherwise_is_reported() {
    let (_dir, board) = board_file(RULE_AREAS);
    let ctx = file_ctx();
    let args = request(&board);
    let plan = match build_plan(&board, "file", RULE_AREAS, &parse_request(&args).unwrap()).unwrap()
    {
        Ok(plan) => plan,
        Err(refusal) => panic!("{}", body(&refusal)),
    };
    let (_, applied) = apply(args.clone(), &ctx).await;
    let applied = body(&applied);
    let uuids: Vec<String> = applied["uuids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap().to_string())
        .collect();
    let written = std::fs::read_to_string(&board).unwrap();
    let request = parse_request(&args).unwrap();
    assert!(file_readback(&written, &plan, &uuids, &request).is_ok());
    let first = plan.keepouts[0].polygon.points_nm[0];
    let vertex = format!(
        "(xy {} {})",
        crate::tools::pcb_board_outline::mm_text(first.0),
        crate::tools::pcb_board_outline::mm_text(first.1)
    );
    assert!(written.contains(&vertex), "{vertex}");
    let moved = written.replacen(&vertex, "(xy 1 1)", 1);
    assert!(file_readback(&moved, &plan, &uuids, &request).is_err());
    let flipped = written.replacen("(pads allowed)", "(pads not_allowed)", 3);
    assert!(file_readback(&flipped, &plan, &uuids, &request).is_err());
}

#[tokio::test]
async fn a_live_board_changed_since_the_dry_run_opens_no_commit() {
    let (_dir, board) = board_file(RULE_AREAS);
    let (state, _server, ctx) = live(&board);
    let plan = body(&call(request(&board), &ctx).await);
    {
        let mut st = state.lock().unwrap();
        st.snapshot = st.snapshot.replace("(xy 106 52)", "(xy 106 51)");
    }
    let mut args = request(&board);
    args["dry_run"] = json!(false);
    args["expected_plan_revision"] = plan["plan_revision"].clone();
    let result = call(args, &ctx).await;
    assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
    let st = state.lock().unwrap();
    assert!(
        !st.commands.iter().any(|c| c == "BeginCommit"),
        "{:?}",
        st.commands
    );
}

#[tokio::test]
async fn every_copper_layer_is_written_in_kicads_layer_order() {
    let (_dir, board) = board_file(RULE_AREAS);
    let mut args = request(&board);
    args["layers"] = json!(["*.Cu"]);
    let (plan, applied) = apply(args, &file_ctx()).await;
    assert!(!applied.is_error, "{}", body(&applied));
    // KiCad 10.0.8 saves a rule area on every layer of this board in its
    // layer ordinals' order (F.Cu 0, B.Cu 2, In1.Cu 4, In2.Cu 6), not the
    // layer table's (kicad_keeps_the_written_keepouts).
    assert_eq!(plan["layers"], json!(["F.Cu", "B.Cu", "In1.Cu", "In2.Cu"]));
    let tree = parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
    let layers: Vec<&str> = zone_named(&tree, "SCREW_B")
        .find("layers")
        .unwrap()
        .children()
        .unwrap()
        .iter()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .collect();
    assert_eq!(layers, ["F.Cu", "B.Cu", "In1.Cu", "In2.Cu"]);
}
