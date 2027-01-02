use super::*;
use crate::fab::capability::JLCPCB_2LAYER;
use copperpour_sexp::parser::parse_sexp;

/// Saved by KiCad 10.0.8's pcbnew; see its README.
const BOARD: &str =
    include_str!("../../../copperpour-core/tests/fixtures/jlcpcb_profile_kicad10.kicad_pcb");
/// kicad-cli 10.0.8's DRC of `BOARD` under probe rules that report the actual
/// distance of every pad pair and hole pair closer than 1 mm.
const ORACLE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/jlcpcb_profile_kicad10.oracle-drc.json");

/// Saved by KiCad 10.0.8, with KiCad's own measurements of it; see its README.
const SHAPES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/jlcpcb_profile_shapes_kicad10.kicad_pcb");
const SHAPES_ORACLE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/jlcpcb_profile_shapes_kicad10.oracle.json"
);
/// Saved by KiCad 10.0.8: something of every kind the profile cannot measure.
const UNMEASURED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/jlcpcb_profile_unmeasured_kicad10.kicad_pcb"
);

const UNSHAPED: &str = "pads with a custom shape, or one that differs by layer";

// The checks against the built-in profile, which most tests here are about.

fn jlcpcb() -> Limits<'static> {
    Limits {
        profile: &JLCPCB_2LAYER,
        copper_layers: 2,
        copper_weight: None,
    }
}

fn run(tree: &SexpNode, color: Option<&str>, mask_rules: NotMeasured) -> Result<Value, String> {
    super::run(tree, &jlcpcb(), color, mask_rules, None)
}

fn check_holes(board: &Board) -> (Check, Check) {
    let (overlap, spacing) = super::check_holes(board, &jlcpcb());
    (overlap, spacing.unwrap())
}

fn check_hole_to_edge(board: &Board) -> Check {
    super::check_hole_to_edge(board, &jlcpcb()).unwrap()
}

fn check_mask_bridges(board: &Board, color: Option<&str>) -> Check {
    super::check_mask_bridges(board, &jlcpcb(), color).unwrap()
}

fn color_limit(color: Option<&str>) -> (f64, String) {
    let (row, applies) = super::color_limit(&jlcpcb(), color);
    (row.unwrap().min_mm, applies)
}

fn board() -> Board {
    read_board(&parse_sexp(BOARD).unwrap())
}

fn shapes() -> (Board, Value) {
    (
        read_board(&parse_sexp(SHAPES).unwrap()),
        serde_json::from_str(SHAPES_ORACLE).unwrap(),
    )
}

fn profile(content: &str, color: Option<&str>) -> Value {
    run(&parse_sexp(content).unwrap(), color, NotMeasured::default()).unwrap()
}

fn components<'a>(profile: &'a Value, check: &str) -> Vec<&'a str> {
    found(profile, check)
        .iter()
        .map(|f| f["component"].as_str().unwrap())
        .collect()
}

/// `(actual, [positions])` of every oracle violation of `kind`.
fn oracle(kind: &str) -> Vec<(f64, Vec<Pt>)> {
    let report: Value = serde_json::from_str(ORACLE).unwrap();
    report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["type"] == kind)
        .map(|v| {
            let text = v["description"].as_str().unwrap();
            let actual = text.split("actual ").nth(1).unwrap();
            let actual: f64 = actual.split(' ').next().unwrap().parse().unwrap();
            let items = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    (
                        i["pos"]["x"].as_f64().unwrap(),
                        i["pos"]["y"].as_f64().unwrap(),
                    )
                })
                .collect();
            (actual, items)
        })
        .collect()
}

fn near(a: Pt, b: Pt) -> bool {
    (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5
}

#[test]
fn copper_gaps_between_pads_agree_with_kicads_drc() {
    let board = board();
    let pairs = oracle("clearance");
    assert!(pairs.len() > 200, "{}", pairs.len());
    for (actual, items) in pairs {
        let find = |p: Pt| {
            board
                .openings
                .iter()
                .find(|pad| pad.front && near(pad.at, p))
                .unwrap_or_else(|| panic!("no front pad at {p:?}"))
        };
        let (a, b) = (find(items[0]), find(items[1]));
        let ours = union_gap(&a.land, &b.land);
        // KiCad prints four decimals.
        assert!(
            (ours - actual).abs() < 2e-4,
            "{}:{} / {}:{}: ours {ours}, KiCad {actual}",
            a.owner,
            a.number,
            b.owner,
            b.number
        );
    }
}

#[test]
fn hole_webs_agree_with_kicads_drc() {
    let board = board();
    let pairs = oracle("hole_to_hole");
    assert_eq!(pairs.len(), 3);
    for (actual, items) in pairs {
        let find = |p: Pt| board.holes.iter().find(|h| near(h.at, p)).unwrap();
        let ours = gap(&find(items[0]).shape, &find(items[1]).shape);
        if actual == 0.0 {
            // KiCad reports an overlap as 0; the fixture's M3 holes 2 mm
            // apart overlap by 3.2 - 2 = 1.2 mm.
            assert!((ours + 1.2).abs() < 1e-9, "{ours}");
        } else {
            assert!((ours - actual).abs() < 2e-4, "ours {ours}, KiCad {actual}");
        }
    }
}

fn summary<'a>(profile: &'a Value, check: &str) -> &'a Value {
    profile["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == check)
        .unwrap()
}

fn found<'a>(profile: &'a Value, check: &str) -> Vec<&'a Value> {
    profile["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["check"] == check)
        .collect()
}

#[test]
fn the_profile_finds_each_planted_fault_against_jlcpcbs_limits() {
    let profile = profile(BOARD, None);
    assert_eq!(profile["complete"], true);

    let overlaps = found(&profile, "hole_overlap");
    assert_eq!(overlaps.len(), 1, "{overlaps:?}");
    assert_eq!(overlaps[0]["component"], "H1:hole, H2:hole");
    assert_eq!(overlaps[0]["severity"], "warning");

    // H3/H4 at 0.3 mm (pad holes, 0.45 mm) and the vias at 0.15 mm (0.2 mm).
    let close = found(&profile, "hole_to_hole");
    assert_eq!(close.len(), 2, "{close:?}");
    let limits: Vec<&Value> = close.iter().map(|f| &f["detail"]["limit_mm"]).collect();
    assert!(limits.contains(&&json!(0.45)) && limits.contains(&&json!(0.2)));

    // H5 sits 1.3 mm from the right edge: 1.3 - 1.1 = 0.2 mm.
    let edge = found(&profile, "hole_to_edge");
    assert_eq!(edge.len(), 1, "{edge:?}");
    assert!((edge[0]["detail"]["web_mm"].as_f64().unwrap() - 0.2).abs() < 1e-6);
    assert_eq!(summary(&profile, "hole_to_edge")["smallest_web_mm"], 0.2);

    // 0.2 mm copper gaps less 2 x 0.05 mm expansion leave 0.10 mm bridges:
    // at the green limit, so none is reported without a colour.
    assert!(found(&profile, "solder_mask_bridge").is_empty());

    // The 0.12 mm board line and the library QFN's 0.12 mm silkscreen.
    let thin = found(&profile, "silkscreen_line_width");
    assert_eq!(thin.len(), 1, "{thin:?}");
    assert_eq!(thin[0]["detail"]["width_mm"], 0.12);
    // The board's line and the QFNs' own.
    assert_eq!(thin[0]["component"], "U1, U2, board");
    assert_eq!(found(&profile, "silkscreen_text_height").len(), 1);
    assert_eq!(found(&profile, "silkscreen_text_thickness").len(), 1);
}

#[test]
fn black_mask_takes_the_wider_bridge_limit() {
    let profile = profile(BOARD, Some("Black"));
    let bridges = found(&profile, "solder_mask_bridge");
    let parts: Vec<&str> = bridges
        .iter()
        .map(|f| f["component"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["U1", "U2"], "{bridges:?}");
    for finding in bridges {
        assert!((finding["detail"]["bridge_mm"].as_f64().unwrap() - 0.1).abs() < 1e-6);
        assert_eq!(finding["detail"]["limit_mm"], 0.13);
        // The pads themselves keep to JLCPCB's figure.
        assert_eq!(finding["detail"]["pads_closer_than_limit"], false);
    }
}

#[test]
fn a_larger_board_expansion_narrows_every_bridge() {
    let wider = BOARD.replace(
        "(pad_to_mask_clearance 0.05)",
        "(pad_to_mask_clearance 0.06)",
    );
    assert_ne!(wider, BOARD);
    let profile = profile(&wider, None);
    let bridges = found(&profile, "solder_mask_bridge");
    assert_eq!(bridges.len(), 2, "{bridges:?}");
    assert!((bridges[0]["detail"]["bridge_mm"].as_f64().unwrap() - 0.08).abs() < 1e-6);
}

#[test]
fn a_pad_margin_overrides_the_board_expansion() {
    let board = parse_sexp(BOARD).unwrap();
    let pad = board
        .find_all("footprint")
        .into_iter()
        .find(|fp| copperpour_sexp::board::footprint_reference(fp).as_deref() == Some("U1"))
        .unwrap()
        .find_all("pad")
        .into_iter()
        .next()
        .unwrap();
    assert!(pad.get(1).and_then(SexpNode::as_str).is_some());
    // Give U1's pad 1 a zero margin as a pad property, after its (size ...).
    let u1 = BOARD.find("(property \"Reference\" \"U1\"").unwrap();
    let size_at = u1 + BOARD[u1..].find("(pad \"1\" smd roundrect").unwrap();
    let size_end = size_at + BOARD[size_at..].find("(size").unwrap();
    let close = size_end + BOARD[size_end..].find(')').unwrap() + 1;
    let edited = format!(
        "{}(solder_mask_margin 0){}",
        &BOARD[..close],
        &BOARD[close..]
    );
    let read = read_board(&parse_sexp(&edited).unwrap());
    let pad1 = read
        .openings
        .iter()
        .find(|p| p.owner == "U1" && p.number == "1")
        .unwrap();
    assert_eq!(pad1.expansion, 0.0);
    let pad2 = read
        .openings
        .iter()
        .find(|p| p.owner == "U1" && p.number == "2")
        .unwrap();
    assert_eq!(pad2.expansion, 0.05);
}

#[test]
fn a_board_without_an_outline_cannot_have_its_edge_webs_measured() {
    let mut board = board();
    board.outline.clear();
    let check = check_hole_to_edge(&board);
    assert_eq!(check.summary["status"], "unavailable");
}

#[test]
fn a_four_layer_board_is_not_measured_against_two_layer_limits() {
    let four =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb");
    let refused = run(&parse_sexp(four).unwrap(), None, NotMeasured::default());
    assert!(refused.unwrap_err().contains("4 copper layers"));
}

#[test]
fn a_custom_pad_is_counted_as_not_measured() {
    let custom = BOARD.replacen("(pad \"1\" smd roundrect", "(pad \"1\" smd custom", 1);
    let read = read_board(&parse_sexp(&custom).unwrap());
    // The first such pad in the file is U2's.
    let (count, examples) = &read.mask_not_measured.0[UNSHAPED];
    assert_eq!(*count, 1);
    assert!(examples[0].ends_with(":1"), "{examples:?}");
}

async fn audit(arguments: Value) -> (bool, Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": {"name": "audit_manufacturing", "arguments": arguments}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    (response["isError"] == true, body)
}

#[tokio::test]
async fn audit_manufacturing_serves_the_profile_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();

    let (error, plain) = audit(json!({"board": board})).await;
    assert!(!error, "{plain}");
    assert!(plain.get("profile").is_none());
    assert!(
        !plain["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["category"] == "fab_profile")
    );

    let (error, profiled) =
        audit(json!({"board": board, "profile": "jlcpcb_2layer", "solder_mask_color": "White"}))
            .await;
    assert!(!error, "{profiled}");
    assert_eq!(profiled["profile"]["id"], PROFILE_ID);
    assert_eq!(
        profiled["profile"]["source"]["doc"],
        "docs/JLCPCB_2_LAYER_PROFILE.md"
    );
    assert!(profiled["profile"].get("findings").is_none());
    let count = profiled["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["category"] == "fab_profile")
        .count();
    assert_eq!(json!(count), profiled["profile"]["violation_count"]);
    assert!(
        profiled["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["check"] == "solder_mask_bridge")
    );

    let (error, refused) = audit(json!({"board": board, "profile": "pcbway_4layer"})).await;
    assert!(error, "{refused}");

    let four = dir.path().join("four.kicad_pcb");
    std::fs::write(
        &four,
        include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb"),
    )
    .unwrap();
    let (error, refused) = audit(json!({"board": four, "profile": "jlcpcb_2layer"})).await;
    assert!(error, "{refused}");
    assert_eq!(refused["error"]["kind"], "invalid_argument");
}

fn hole(owner: &str, at: Pt, diameter: f64) -> Hole {
    Hole {
        owner: owner.to_string(),
        plated: false,
        via: false,
        castellated: false,
        at,
        shape: Shape {
            core: vec![at],
            radius: diameter / 2.0,
        },
        diameter,
    }
}

#[test]
fn one_drill_hit_shared_by_two_pads_is_not_an_overlap() {
    let board = Board {
        copper_layers: 2,
        holes: vec![
            hole("MX1:hole", (10.0, 10.0), 4.0),
            hole("MX2:hole", (10.0, 10.0), 4.0),
            hole("MX3:hole", (10.0, 10.5), 4.0),
        ],
        ..Board::default()
    };
    let (overlap, _) = check_holes(&board);
    // MX1 and MX2 coincide; each overlaps MX3.
    assert_eq!(overlap.findings.len(), 2, "{:?}", overlap.findings);
}

/// Only two vias take the smaller via limit. A via beside a pad's hole takes
/// the pad's, whichever of the two comes first.
#[test]
fn a_via_beside_a_pad_hole_takes_the_pad_hole_limit() {
    let drilled = |owner: &str, x: f64, plated: bool, via: bool| Hole {
        plated,
        via,
        ..hole(owner, (x, 0.0), 0.4)
    };
    // Webs of 0.3 mm: between the 0.2 mm via limit and the 0.45 mm pad limit.
    let close = |a: Hole, b: Hole| {
        let board = Board {
            copper_layers: 2,
            holes: vec![a, b],
            ..Board::default()
        };
        check_holes(&board).1.findings
    };
    for plated in [true, false] {
        for (via_x, pad_x) in [(0.0, 0.7), (0.7, 0.0)] {
            let found = close(
                drilled("via", via_x, true, true),
                drilled("J1:1", pad_x, plated, false),
            );
            assert_eq!(found.len(), 1, "plated {plated}, via at {via_x}: {found:?}");
            assert_eq!(found[0]["detail"]["web_mm"], 0.3);
            assert_eq!(found[0]["detail"]["limit_mm"], 0.45);
        }
    }
    let vias = close(
        drilled("via", 0.0, true, true),
        drilled("via", 0.7, true, true),
    );
    assert!(vias.is_empty(), "{vias:?}");
}

#[test]
fn pads_whose_copper_touches_share_one_opening() {
    let pad = |number: &str, x: f64| {
        let square = |half: f64| {
            let core = [(-half, -half), (half, -half), (half, half), (-half, half)];
            vec![Shape {
                core: core.map(|(dx, dy)| (x + dx, dy)).to_vec(),
                radius: 0.0,
            }]
        };
        MaskOpening {
            owner: "U9".to_string(),
            number: number.to_string(),
            net: None,
            at: (x, 0.0),
            front: true,
            bare_hole: false,
            land: square(0.5),
            opening: square(0.55),
            expansion: 0.05,
        }
    };
    let touching = Board {
        copper_layers: 2,
        openings: vec![pad("1", 0.0), pad("2", 1.0)],
        ..Board::default()
    };
    assert!(check_mask_bridges(&touching, None).findings.is_empty());
    let apart = Board {
        copper_layers: 2,
        openings: vec![pad("1", 0.0), pad("2", 1.15)],
        ..Board::default()
    };
    // 0.15 mm of copper less 2 x 0.05 mm: a 0.05 mm bridge.
    let found = check_mask_bridges(&apart, None).findings;
    assert_eq!(found.len(), 1);
    assert!((found[0]["detail"]["bridge_mm"].as_f64().unwrap() - 0.05).abs() < 1e-9);
    // Two bare holes that close have nothing to solder between them, but a
    // bare hole beside a pad does.
    let holes = |bare: [bool; 2]| {
        let mut openings = vec![pad("1", 0.0), pad("2", 1.15)];
        openings[0].bare_hole = bare[0];
        openings[1].bare_hole = bare[1];
        let board = Board {
            copper_layers: 2,
            openings,
            ..Board::default()
        };
        check_mask_bridges(&board, None).findings.len()
    };
    assert_eq!(holes([true, true]), 0);
    assert_eq!(holes([true, false]), 1);
}

/// Every pair of mask openings KiCad plots with less than 0.5 mm between them:
/// each pad shape, larger and smaller than its pad, turned, on both sides.
#[test]
fn mask_webs_are_those_kicad_plots() {
    let (board, oracle) = shapes();
    let mut compared = 0;
    for web in oracle["mask_webs"].as_array().unwrap() {
        let kicad = web["web_mm"].as_f64().unwrap();
        if kicad < -0.5 {
            // One hole's opening on another's: no pair of openings to find.
            continue;
        }
        let find = |i: usize| {
            let at = &web["at"][i];
            let at = (at["x"].as_f64().unwrap(), at["y"].as_f64().unwrap());
            board
                .openings
                .iter()
                .find(|o| Some(o.front) == web["front"].as_bool() && near(o.at, at))
                .unwrap_or_else(|| panic!("no opening at {at:?}"))
        };
        let (a, b) = (find(0), find(1));
        let ours = union_gap(&a.opening, &b.opening);
        // KiCad plots the corners a larger opening rounds off as 45 degree
        // chords, up to 0.004 mm inside the arc for 0.05 mm of expansion.
        assert!(
            (ours - kicad).abs() < 0.0045,
            "{} {}: ours {ours}, KiCad {kicad}",
            a.owner,
            b.owner
        );
        compared += 1;
    }
    assert_eq!(compared, 32);
    assert!(board.mask_not_measured.0.is_empty());
}

#[test]
fn copper_gaps_of_every_pad_shape_agree_with_kicads_drc() {
    let (board, oracle) = shapes();
    let gaps = oracle["pad_gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 26);
    for gap in gaps {
        let find = |i: usize| {
            let label = gap["pads"][i].as_str().unwrap();
            board
                .openings
                .iter()
                .find(|o| format!("{}:{}", o.owner, o.number) == label)
                .unwrap_or_else(|| panic!("no opening of {label}"))
        };
        let ours = union_gap(&find(0).land, &find(1).land);
        let kicad = gap["gap_mm"].as_f64().unwrap();
        assert!(
            (ours - kicad).abs() < 2e-4,
            "{gap}: ours {ours}, KiCad {kicad}"
        );
    }
}

/// A rounded rectangle's corner, an arc in a polygon, a Bezier curve and a
/// circle, the last also from a slot.
#[test]
fn webs_to_curved_edges_agree_with_kicads_outline() {
    let (board, oracle) = shapes();
    let webs = oracle["edge_webs"].as_object().unwrap();
    assert_eq!(webs.len(), 5);
    for (reference, kicad) in webs {
        let owner = format!("{reference}:hole");
        let hole = board.holes.iter().find(|h| h.owner == owner).unwrap();
        let core = &hole.shape.core;
        let ours = board
            .outline
            .iter()
            .map(|e| e.distance(core[0], core[core.len() - 1]))
            .fold(f64::INFINITY, f64::min)
            - hole.shape.radius;
        let kicad = kicad.as_f64().unwrap();
        // KiCad's outline polygon has chords up to 0.005 mm inside the curve.
        assert!(
            (ours - kicad).abs() < 0.005,
            "{owner}: ours {ours}, KiCad {kicad}"
        );
    }
    // By hand: 5 mm to the corner's centre at (5, 5), and the circle's radius.
    let web = |owner: &str| {
        let hole = board.holes.iter().find(|h| h.owner == owner).unwrap();
        board
            .outline
            .iter()
            .map(|e| e.distance(hole.at, hole.at))
            .fold(f64::INFINITY, f64::min)
            - hole.shape.radius
    };
    let corner = 5.0 - 3.2 * std::f64::consts::SQRT_2 - 0.3;
    assert!((web("E1:hole") - corner).abs() < 1e-9);
    assert!((web("E4:hole") - 0.275).abs() < 1e-9);
}

#[test]
fn silkscreen_pens_are_those_kicad_plots_with() {
    let (board, oracle) = shapes();
    let pens = oracle["silkscreen_pens_mm"].as_object().unwrap();
    assert_eq!(pens.len(), 12);
    for (reference, kicad) in pens {
        let mut ours: Vec<f64> = board
            .silk_lines
            .iter()
            .filter(|l| &l.owner == reference)
            .map(|l| l.width)
            .chain(
                board
                    .silk_texts
                    .iter()
                    .filter(|t| &t.owner == reference)
                    .map(|t| t.thickness.unwrap()),
            )
            .map(round3)
            .collect();
        ours.sort_by(f64::total_cmp);
        ours.dedup();
        if reference == "S09" {
            // A solid area: the pen that edges it draws no line of its own.
            assert!(ours.is_empty(), "{ours:?}");
        } else {
            assert_eq!(&json!(ours), kicad, "{reference}");
        }
    }
}

#[test]
fn each_limit_falls_between_the_fixtures_near_misses() {
    let profile = profile(SHAPES, None);
    assert_eq!(profile["complete"], true, "{}", profile["checks"]);

    // One hole drilled twice in turned footprints (H1/H2, H3/H4) is no
    // overlap; the same hole plated and not (H5), and a crossed plated hole
    // (H6), are errors.
    let overlaps = found(&profile, "hole_overlap");
    assert_eq!(
        components(&profile, "hole_overlap"),
        ["H5:hole, H5:1", "H6:1, H6:1"]
    );
    assert!(overlaps.iter().all(|f| f["severity"] == "error"));
    assert!(
        overlaps[0]["issue"]
            .as_str()
            .unwrap()
            .ends_with("are the same hole, plated and not plated")
    );

    // 0.449 and 0.199 mm, but not 0.451 and 0.201 mm.
    let close: Vec<(&str, f64, f64)> = found(&profile, "hole_to_hole")
        .iter()
        .map(|f| {
            (
                f["component"].as_str().unwrap(),
                f["detail"]["web_mm"].as_f64().unwrap(),
                f["detail"]["limit_mm"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        close,
        [("H7:hole, H7:hole", 0.449, 0.45), ("via, via", 0.199, 0.2)]
    );

    // E4 is 0.275 mm from a circle, and E6 is castellated.
    let mut edge = components(&profile, "hole_to_edge");
    edge.sort_unstable();
    assert_eq!(edge, ["E1:hole", "E2:hole", "E3:hole", "E5:hole"]);
    let summary_of = summary(&profile, "hole_to_edge");
    assert_eq!(summary_of["castellated_holes_skipped"], 1);

    // Black front: 0.129 mm but not 0.131 mm. The back's own colour has no
    // published figure, so green's: 0.099 mm but not 0.101 mm.
    let bridges = components(&profile, "solder_mask_bridge");
    for (part, reported) in [("L1", true), ("L2", false), ("L3", true), ("L4", false)] {
        assert_eq!(bridges.contains(&part), reported, "{part}: {bridges:?}");
    }
    // Mask-only apertures 0.07 mm apart, a bare hole, and an untented via.
    for part in ["A1", "A2", "A3, via"] {
        assert!(bridges.contains(&part), "{part}: {bridges:?}");
    }
    // Two bare holes: the hole checks have them.
    assert!(!bridges.contains(&"H7"));
    let sides = &summary(&profile, "solder_mask_bridge")["sides"];
    assert_eq!(sides[0]["limit_mm"], 0.13);
    assert_eq!(sides[1]["limit_mm"], 0.1);
    let note = sides[1]["limit_applies_to"].as_str().unwrap();
    assert!(note.contains("#204060FF"), "{note}");

    let widths: Vec<&Value> = found(&profile, "silkscreen_line_width")
        .iter()
        .map(|f| &f["detail"]["width_mm"])
        .collect();
    assert_eq!(widths, [&json!(0.08), &json!(0.149)]);
    let strokes: Vec<&Value> = found(&profile, "silkscreen_text_thickness")
        .iter()
        .map(|f| &f["detail"]["thickness_mm"])
        .collect();
    assert_eq!(
        strokes,
        [&json!(0.08), &json!(0.1), &json!(0.125), &json!(0.149)]
    );
    // 0.99 mm but not 1.0 mm; the hidden and the empty 0.7 mm fields draw
    // nothing.
    let low = found(&profile, "silkscreen_text_height");
    assert_eq!(low.len(), 1, "{low:?}");
    assert_eq!(low[0]["detail"]["height_mm"], 0.99);
}

#[test]
fn what_cannot_be_measured_leaves_the_profile_incomplete() {
    let profile = profile(UNMEASURED, None);
    assert_eq!(profile["complete"], false);
    let missed = |check: &str| -> (String, Vec<(String, u64)>) {
        let check = summary(&profile, check);
        let missed = check["not_measured"].as_array().unwrap().iter();
        (
            check["status"].as_str().unwrap().to_string(),
            missed
                .map(|m| {
                    (
                        m["what"].as_str().unwrap().to_string(),
                        m["count"].as_u64().unwrap(),
                    )
                })
                .collect(),
        )
    };
    let partial = |what: &str, count: u64| ("partial".to_string(), vec![(what.to_string(), count)]);
    let vias = partial("vias drilled at their net class's size", 2);
    assert_eq!(missed("hole_overlap"), vias);
    assert_eq!(missed("hole_to_hole"), vias);
    assert_eq!(missed("hole_to_edge"), vias);
    let (status, mask) = missed("solder_mask_bridge");
    assert_eq!(status, "partial");
    let opened = "graphics, text, zones and tracks that open the solder mask";
    assert_eq!(mask, [(opened.to_string(), 1), (UNSHAPED.to_string(), 3)]);
    // The dimension is all the silkscreen there is.
    assert_eq!(missed("silkscreen").0, "unavailable");
}

#[test]
fn a_check_that_cannot_run_still_names_its_limit() {
    let open = BOARD.replace("(layer \"Edge.Cuts\")", "(layer \"Dwgs.User\")");
    assert_ne!(open, BOARD);
    let profile = profile(&open, None);
    assert_eq!(profile["complete"], false);
    let edge = summary(&profile, "hole_to_edge");
    assert_eq!(edge["status"], "unavailable");
    assert_eq!(edge["limit_mm"], 0.275);
    assert!(
        edge["limit_source"]
            .as_str()
            .unwrap()
            .starts_with("Derived, not published")
    );
}

#[test]
fn an_edge_that_does_not_read_is_not_passed_over() {
    let broken = SHAPES.replacen("(gr_curve", "(gr_ellipse", 1);
    let profile = profile(&broken, None);
    let edge = summary(&profile, "hole_to_edge");
    assert_eq!(edge["status"], "partial");
    assert_eq!(edge["not_measured"][0]["examples"][0], "board gr_ellipse");
}

#[test]
fn openings_closer_than_the_boards_minimum_web_are_joined() {
    let joined = BOARD.replace(
        "(pad_to_mask_clearance 0.05)",
        "(pad_to_mask_clearance 0.05) (solder_mask_min_width 0.15)",
    );
    let profile = profile(&joined, None);
    assert_eq!(components(&profile, "solder_mask_bridge"), ["U1", "U2"]);
    let first = found(&profile, "solder_mask_bridge")[0];
    assert_eq!(first["detail"]["merged_by_mask_min_width"], true);
    assert_eq!(first["detail"]["bridge_mm"], 0.1);
}

#[test]
fn the_smallest_web_is_the_smallest_of_all_pairs() {
    // Webs of 0.5, 0.98 and 2.22 mm: none is a violation, and the closest
    // pair's boxes are further apart than the limit.
    let board = Board {
        copper_layers: 2,
        holes: vec![
            hole("H1", (0.0, 0.0), 1.0),
            hole("H2", (1.5, 0.0), 1.0),
            hole("H3", (2.9, 1.4), 1.0),
        ],
        ..Board::default()
    };
    let (_, spacing) = check_holes(&board);
    assert_eq!(spacing.summary["smallest_web_mm"], 0.5);
    assert!(spacing.findings.is_empty());
}

#[test]
fn a_segment_is_measured_to_an_arc_wherever_it_is_nearest() {
    // The upper half of the unit circle, y up here.
    let arc = Edge::arc((1.0, 0.0), (0.0, 1.0), (-1.0, 0.0));
    for (a, b, expected, why) in [
        ((-2.0, 1.5), (2.0, 1.5), 0.5, "over the top"),
        ((-2.0, 0.5), (2.0, 0.5), 0.0, "through it"),
        ((0.0, 0.0), (0.0, 0.0), 1.0, "at its centre"),
        ((-0.2, 0.3), (0.2, 0.3), 1.0 - 0.2_f64.hypot(0.3), "inside"),
        ((-2.0, -1.0), (2.0, -1.0), 1.0, "under its ends"),
        ((0.0, 3.0), (0.0, 1.25), 0.25, "end on"),
    ] {
        let d = arc.distance(a, b);
        assert!((d - expected).abs() < 1e-12, "{why}: {d}");
        assert!((arc.distance(b, a) - d).abs() < 1e-12, "{why}");
    }
}

#[test]
fn tenting_is_read_in_every_form_kicad_has_written() {
    let board = |setup: &str, via: &str| {
        let text =
            format!("(kicad_pcb (setup {setup}) (via (at 1 1) (size 0.6) (drill 0.3) {via}))");
        let read = read_board(&parse_sexp(&text).unwrap());
        let open: Vec<bool> = read.openings.iter().map(|o| o.front).collect();
        (open.contains(&true), open.contains(&false))
    };
    // Which sides are open, as kicad-cli 10.0.8 plots each.
    assert_eq!(board("", ""), (false, false));
    assert_eq!(board("(tenting (front no) (back yes))", ""), (true, false));
    assert_eq!(board("(tenting none)", ""), (true, true));
    assert_eq!(board("(tenting none)", "(tenting front)"), (false, true));
    assert_eq!(board("", "(tenting (front no) (back none))"), (true, false));
    assert_eq!(board("(pcbplotparams (viasonmask yes))", ""), (true, true));
}

#[test]
fn a_file_without_a_layer_table_is_kicads_default_two_layer_board() {
    let read = read_board(&parse_sexp("(kicad_pcb (version 20260206))").unwrap());
    assert_eq!(read.copper_layers, 2);
}

#[test]
fn footprints_that_do_not_read_leave_every_check_unmeasured() {
    let old = "(kicad_pcb (module R1 (layer F.Cu) (at 5 5) (fp_text reference R1 (at 0 0) (layer F.SilkS))))";
    let profile = profile(old, None);
    for check in profile["checks"].as_array().unwrap() {
        assert_eq!(check["status"], "unavailable", "{check}");
    }
}

#[test]
fn the_colour_argument_overrides_the_stackup_on_both_sides() {
    let mut board = read_board(&parse_sexp(BOARD).unwrap());
    board.mask_colors = (Some("Black".to_string()), Some("White".to_string()));
    let limits = |argument: Option<&str>| -> Vec<Value> {
        let check = check_mask_bridges(&board, argument);
        let sides = check.summary["sides"].as_array().unwrap().iter();
        sides.map(|side| side["limit_mm"].clone()).collect()
    };
    assert_eq!(limits(None), [0.13, 0.13]);
    assert_eq!(limits(Some("Green")), [0.1, 0.1]);
}

#[test]
fn mask_colours_without_a_published_figure_say_so() {
    assert_eq!(color_limit(Some("Matte Black")).0, 0.13);
    assert_eq!(color_limit(Some("White")).0, 0.13);
    assert_eq!(color_limit(Some("Purple")).0, 0.1);
    let (limit, note) = color_limit(Some("#000000FF"));
    assert_eq!(limit, 0.1);
    assert!(note.contains("no figure") && note.contains("#000000FF"));
    assert!(color_limit(None).1.contains("not set"));
}

/// KiCad reads a zero margin in files up to 20240201 as none of its own:
/// "In pre-9.0 files "0" meant inherit" (`pcb_io_kicad_sexpr_parser.cpp`).
#[test]
fn a_zero_margin_in_an_older_file_is_inherited() {
    let expansions = |version: &str, pad: &str, footprint: &str| {
        let text = format!(
            r#"(kicad_pcb (version {version}) (setup (pad_to_mask_clearance 0.05))
                 (footprint "t:R" (layer "F.Cu") (at 5 5) (property "Reference" "R1" (at 0 0))
                   {footprint}
                   (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") {pad})))"#
        );
        read_board(&parse_sexp(&text).unwrap()).openings[0].expansion
    };
    let (zero, own) = ("(solder_mask_margin 0)", "(solder_mask_margin 0.06)");
    for (version, inherits) in [("20221018", true), ("20240201", true), ("20240202", false)] {
        let or_zero = |inherited: f64| if inherits { inherited } else { 0.0 };
        assert_eq!(expansions(version, zero, ""), or_zero(0.05), "{version}");
        assert_eq!(expansions(version, "", zero), or_zero(0.05), "{version}");
        assert_eq!(expansions(version, zero, own), or_zero(0.06), "{version}");
        assert_eq!(expansions(version, own, zero), 0.06, "{version}");
    }
}

/// The same board on either side of the cutoff, against KiCad 10's resave of it.
#[test]
fn zero_margins_are_read_as_kicad_resaves_them() {
    const INPUT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/jlcpcb_profile_zero_margin.kicad_pcb"
    );
    let expansions = |text: &str| -> BTreeMap<String, f64> {
        read_board(&parse_sexp(text).unwrap())
            .openings
            .into_iter()
            .map(|opening| (opening.owner, opening.expansion))
            .collect()
    };
    let later = INPUT.replace("(version 20240201)", "(version 20240202)");
    assert_ne!(later, INPUT);
    for (input, resaved, expected) in [
        (
            INPUT,
            include_str!(
                "../../../copperpour-core/tests/fixtures/jlcpcb_profile_zero_margin_20240201_kicad10.kicad_pcb"
            ),
            [0.05, 0.05, 0.06, 0.06],
        ),
        (
            &later,
            include_str!(
                "../../../copperpour-core/tests/fixtures/jlcpcb_profile_zero_margin_20240202_kicad10.kicad_pcb"
            ),
            [0.0, 0.0, 0.0, 0.06],
        ),
    ] {
        let read = expansions(input);
        assert_eq!(read, expansions(resaved));
        let rows = [
            "PAD_ZERO",
            "FOOTPRINT_ZERO",
            "PAD_ZERO_FOOTPRINT_SET",
            "PAD_SET_FOOTPRINT_ZERO",
        ];
        assert_eq!(rows.map(|row| read[row]), expected);
    }
}

#[test]
fn custom_rules_that_set_the_expansion_are_not_passed_over() {
    let board = dru_rules::RulesBoard::of(&parse_sexp(BOARD).unwrap());
    let counts = |rules: &str| -> usize {
        let read = mask_rules_not_measured(Some(Ok(rules.to_string())), &board);
        read.0.values().map(|(count, _)| count).sum()
    };
    let rule = "(version 1)\n(rule open (constraint solder_mask_expansion (opt 0.06mm)))\n";
    assert_eq!(counts(rule), 1);
    // A rule KiCad would refuse still says what it was for, beside its fault.
    assert_eq!(counts(&rule.replace("0.06mm", "0.06furlong")), 2);
    // Nothing is read of a file with a text variable, or one cut short.
    assert_eq!(counts(&rule.replace("0.06mm", "${MASK_MARGIN}")), 1);
    assert_eq!(counts("(version 1)\n(rule open (constraint"), 1);
    assert_eq!(
        counts("(version 1)\n(rule c (constraint clearance (min 0.2mm)))\n"),
        0
    );
    // A layer clause may use the board's own name for the layer.
    let named = "(version 1)\n(rule c (layer \"Mask side\") (constraint clearance (min 0.2mm)))\n";
    assert_eq!(counts(named), 1);
    let renamed = BOARD.replacen(
        "(0 \"F.Cu\" signal)",
        "(0 \"F.Cu\" signal \"Mask side\")",
        1,
    );
    assert_ne!(renamed, BOARD);
    let renamed = dru_rules::RulesBoard::of(&parse_sexp(&renamed).unwrap());
    let read = mask_rules_not_measured(Some(Ok(named.to_string())), &renamed);
    assert!(read.0.is_empty());
    // KiCad 10 drops a file with a net chain constraint, and may open this board.
    assert_eq!(
        counts("(version 1)\n(rule c (constraint net_chain_length (max 50mm)))\n"),
        1
    );
    // KiCad 10 also drops files with hole_aspect_ratio or microvia_stack_depth;
    // a KiCad 11 board accepts both.
    let kicad_11 = dru_rules::RulesBoard::of(
        &parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/via_stacks_kicad11.kicad_pcb"
        ))
        .unwrap(),
    );
    for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
        let dru = format!("(version 1)\n(rule c (constraint {kind} (max 2)))\n");
        assert_eq!(counts(&dru), 1, "{kind} on KiCad 10");
        let read = mask_rules_not_measured(Some(Ok(dru)), &kicad_11);
        assert!(read.0.is_empty(), "{kind} on KiCad 11: {:?}", read.0);
    }
    assert_eq!(counts("(version 1)\n# solder_mask_expansion\n"), 0);
    assert!(mask_rules_not_measured(None, &board).0.is_empty());
    let unread = mask_rules_not_measured(Some(Err("denied".to_string())), &board);
    assert_eq!(unread.0.len(), 1);
}

#[tokio::test]
async fn a_board_whose_rules_set_the_expansion_is_served_as_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let arguments = json!({"board": board, "profile": "jlcpcb_2layer"});
    let (_, whole) = audit(arguments.clone()).await;
    assert_eq!(whole["profile"]["complete"], true);
    assert!(!whole["summary"].as_str().unwrap().contains("not_measured"));
    std::fs::write(
        board.with_extension("kicad_dru"),
        "(version 1)\n(rule open (constraint solder_mask_expansion (opt 0.06mm)))\n",
    )
    .unwrap();
    let (error, ruled) = audit(arguments.clone()).await;
    assert!(!error, "{ruled}");
    assert_eq!(ruled["profile"]["complete"], false);
    assert_eq!(ruled["sources"]["custom_rules"], "custom_rules_file");
    assert!(ruled["summary"].as_str().unwrap().contains("not_measured"));
    let mask = summary(&ruled["profile"], "solder_mask_bridge");
    assert_eq!(mask["status"], "partial");
    assert_eq!(mask["not_measured"][0]["examples"][0], "open");

    // KiCad 10, which may open this board, drops a file with a net chain rule.
    std::fs::write(
        board.with_extension("kicad_dru"),
        "(version 1)\n(rule chain (constraint stub_length (max 1mm)))\n",
    )
    .unwrap();
    let (error, dropped) = audit(arguments).await;
    assert!(!error, "{dropped}");
    let mask = summary(&dropped["profile"], "solder_mask_bridge");
    assert!(
        mask["not_measured"][0]["examples"][0]
            .as_str()
            .unwrap()
            .contains("'stub_length' is a KiCad 11 constraint"),
        "{mask}"
    );
}

#[tokio::test]
async fn arguments_that_contradict_the_profile_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let (error, refused) =
        audit(json!({"board": board, "profile": "jlcpcb_2layer", "fab_house": "oshpark"})).await;
    assert!(error, "{refused}");
    assert_eq!(refused["error"]["field"], "fab_house");
    let (error, refused) = audit(json!({"board": board, "solder_mask_color": "Black"})).await;
    assert!(error, "{refused}");
    assert_eq!(refused["error"]["field"], "solder_mask_color");
    let (error, served) =
        audit(json!({"board": board, "profile": "jlcpcb_2layer", "fab_house": "JLCPCB"})).await;
    assert!(!error, "{served}");
}

// A caller's own profile.

const EXAMPLE: &str = include_str!("../../../../examples/fab_profile.example.toml");
const SIX_LAYERS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/reference_planes_kicad10.kicad_pcb");

/// A profile read from a file that gives `limits`.
fn custom(limits: Value) -> CapabilityProfile {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fab.json");
    let file = json!({ "schema_version": 1, "id": "own", "fab_house": "Own", "limits": limits });
    std::fs::write(&path, file.to_string()).unwrap();
    crate::fab::capability::read_profile(&path).unwrap()
}

fn run_custom(content: &str, color: Option<&str>, limits: Value) -> Value {
    let profile = custom(limits);
    let tree = parse_sexp(content).unwrap();
    let limits = Limits::of(&profile, &tree);
    super::run(&tree, &limits, color, NotMeasured::default(), None).unwrap()
}

/// `{limit: reason}` of the profile's `not_measured`.
fn reasons(profile: &Value) -> BTreeMap<&str, &str> {
    let entries = profile["not_measured"].as_array().unwrap().iter();
    entries
        .map(|e| (e["what"].as_str().unwrap(), e["reason"].as_str().unwrap()))
        .collect()
}

fn checks_run(profile: &Value) -> Vec<&str> {
    let checks = profile["checks"].as_array().unwrap().iter();
    checks.map(|c| c["check"].as_str().unwrap()).collect()
}

/// The built-in profile holds no figure for these, and a caller is told.
#[tokio::test]
async fn limits_the_built_in_profile_leaves_out_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let (error, body) = audit(json!({"board": board, "profile": "jlcpcb_2layer"})).await;
    assert!(!error, "{body}");
    assert_eq!(body["profile"]["complete"], true);
    let mut missed = reasons(&body["profile"]);
    // There is no project beside the board.
    assert!(missed.remove("track_width").unwrap().contains("could not"));
    assert_eq!(
        missed,
        BTreeMap::from([
            ("annular_width", NOT_GIVEN),
            ("clearance", NOT_GIVEN),
            ("drill_diameter", NOT_GIVEN),
        ])
    );
    let summary = body["summary"].as_str().unwrap();
    assert!(
        summary.contains("has no limit for clearance, drill_diameter, annular_width."),
        "{summary}"
    );
}

#[tokio::test]
async fn a_callers_profile_sets_every_limit_it_gives() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let profile = dir.path().join("acme.toml");
    std::fs::write(&board, SHAPES).unwrap();
    std::fs::write(&profile, EXAMPLE).unwrap();
    let arguments = json!({"board": board, "profile_path": profile, "solder_mask_color": "Green"});
    let track = |body: &Value| -> Vec<String> {
        let found = body["findings"].as_array().unwrap().iter();
        let issues = found.filter_map(|f| f["issue"].as_str());
        let track = issues.filter(|issue| issue.contains("minimum track width"));
        track.map(str::to_string).collect()
    };

    // Without a project there is no track width rule to compare.
    let (error, body) = audit(arguments.clone()).await;
    assert!(!error, "{body}");
    assert!(reasons(&body["profile"])["track_width"].contains("could not be read"));
    assert_eq!(body["profile"]["not_measured"][0]["limit_mm"], 0.127);

    let mut project: Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
    ))
    .unwrap();
    project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.12);
    std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
    let (error, body) = audit(arguments).await;
    assert!(!error, "{body}");
    assert_eq!(body["fab_house"], "Acme PCB");
    assert_eq!(
        track(&body),
        ["Configured minimum track width (0.12mm) is below Acme PCB capability (0.127mm)"]
    );
    let mils = dir.path().join("mils.toml");
    std::fs::write(&mils, EXAMPLE.replacen("0.127", "0.1524", 1)).unwrap();
    project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.152);
    std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
    let (_, rounded) = audit(json!({"board": board, "profile_path": mils})).await;
    assert_eq!(
        track(&rounded),
        ["Configured minimum track width (0.152mm) is below Acme PCB capability (0.1524mm)"]
    );

    let served = &body["profile"];
    assert_eq!(served["id"], "acme_standard");
    assert_eq!(
        served["source"],
        json!({"page": "Acme PCB capability page, standard service"})
    );
    let spacing = summary(served, "hole_to_hole");
    assert_eq!(
        (&spacing["limit_mm"], &spacing["via_limit_mm"]),
        (&json!(0.25), &json!(0.25))
    );
    assert_eq!(spacing["limit_source"], "Hole to hole: 0.25 mm");
    let issues = body["findings"].as_array().unwrap().iter();
    let via = issues
        .filter(|f| f["check"] == "hole_to_hole")
        .map(|f| f["issue"].as_str().unwrap())
        .find(|issue| issue.contains("via"))
        .unwrap();
    assert!(
        via.ends_with("0.199 mm apart, under Acme PCB's 0.25 mm"),
        "{via}"
    );
    let silk = summary(served, "silkscreen");
    assert_eq!(
        (&silk["limit_mm"], &silk["text_height_limit_mm"]),
        (&json!(0.12), &Value::Null)
    );

    // It gives a drill diameter, which nothing here measures.
    assert_eq!(served["complete"], false);
    let missed = reasons(served);
    assert_eq!(
        missed.keys().copied().collect::<Vec<_>>(),
        [
            "annular_width",
            "clearance",
            "drill_diameter",
            "silkscreen_text_height"
        ]
    );
    assert!(missed["drill_diameter"].contains("run_drc"), "{missed:?}");
    let text = body["summary"].as_str().unwrap();
    assert!(text.contains("found for Acme PCB."), "{text}");
    assert!(!text.contains("generic"), "{text}");
}

#[test]
fn a_profile_runs_only_the_checks_it_has_limits_for() {
    let profile = run_custom(
        SHAPES,
        None,
        json!({ "silkscreen_line_width": [{ "min_mm": 0.15 }] }),
    );
    // An overlap is a fault whatever the limits.
    assert_eq!(checks_run(&profile), ["hole_overlap", "silkscreen"]);
    assert!(found(&profile, "silkscreen_text_height").is_empty());
    assert!(!found(&profile, "silkscreen_line_width").is_empty());
    assert_eq!(profile["complete"], true);
    assert_eq!(reasons(&profile).len(), 8);

    // Two vias have a limit here, a via and a pad none.
    let profile = run_custom(
        SHAPES,
        None,
        json!({ "via_hole_to_hole": [{ "min_mm": 0.2 }] }),
    );
    assert_eq!(components(&profile, "hole_to_hole"), ["via, via"]);
    assert_eq!(summary(&profile, "hole_to_hole")["limit_mm"], Value::Null);
}

/// A via limit above the pad limit still reaches every pair under it.
#[test]
fn the_larger_of_the_two_hole_limits_sets_the_search() {
    let via = |x: f64| Hole {
        via: true,
        plated: true,
        ..hole("via", (x, 0.0), 0.2)
    };
    let board = Board {
        copper_layers: 2,
        // Webs of 0.1 mm between the pads and 0.4 mm between the vias.
        holes: vec![
            hole("H1", (-5.0, 0.0), 0.2),
            hole("H2", (-4.7, 0.0), 0.2),
            via(0.0),
            via(0.6),
        ],
        ..Board::default()
    };
    let profile = custom(json!({
        "hole_to_hole": [{ "min_mm": 0.05 }],
        "via_hole_to_hole": [{ "min_mm": 0.5 }],
    }));
    let limits = Limits {
        profile: &profile,
        ..jlcpcb()
    };
    let (_, spacing) = super::check_holes(&board, &limits);
    let found = spacing.unwrap().findings;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["detail"]["limit_mm"], 0.5);
}

#[test]
fn the_copper_weight_of_a_board_picks_its_rows() {
    let limits = json!({
        "hole_to_edge": [{ "min_mm": 0.3, "max_copper_weight_oz": 1 }, { "min_mm": 0.5 }],
        "silkscreen_line_width": [{ "min_mm": 0.12, "max_copper_weight_oz": 1 }, { "min_mm": 0.2 }],
    });
    // Without the project's outline the edge check still names its limit.
    let picked = |content: &str| {
        let profile = run_custom(content, None, limits.clone());
        let limit = |check: &str| summary(&profile, check)["limit_mm"].as_f64().unwrap();
        let picked = (limit("hole_to_edge"), limit("silkscreen"));
        (picked, profile)
    };
    let heavy = |content: &str, nth: usize| {
        let (at, _) = content.match_indices("(thickness 0.035)").nth(nth).unwrap();
        let (before, after) = content.split_at(at);
        before.to_string() + &after.replacen("0.035", "0.07", 1)
    };
    assert_eq!(picked(SIX_LAYERS).0, (0.3, 0.12));
    assert_eq!(picked(&heavy(SIX_LAYERS, 0)).0, (0.5, 0.2));
    // An inner layer is under no silkscreen.
    assert_eq!(picked(&heavy(SIX_LAYERS, 2)).0, (0.5, 0.12));

    // No stackup, or one that does not give every layer: 1 oz, and not sure.
    let (limits_used, profile) = picked(BOARD);
    assert_eq!(limits_used, (0.3, 0.12));
    assert_eq!(profile["complete"], false);
    let missed = reasons(&profile);
    assert!(missed["hole_to_edge"].contains("1 oz was taken"));
    let unset = SIX_LAYERS.replacen("(thickness 0.035)", "", 1);
    assert!(reasons(&picked(&unset).1)["hole_to_edge"].contains("1 oz was taken"));
}

#[test]
fn a_limit_whose_check_could_not_run_is_not_measured() {
    let open = SHAPES.replace("(layer \"Edge.Cuts\")", "(layer \"Dwgs.User\")");
    let limits = json!({
        "hole_to_edge": [{ "min_mm": 0.3 }],
        "hole_to_hole": [{ "min_mm": 0.3 }],
    });
    let profile = run_custom(&open, None, limits);
    assert_eq!(profile["complete"], false);
    let missed = reasons(&profile);
    assert!(missed["hole_to_edge"].contains("could not measure anything"));
    assert!(!missed.contains_key("hole_to_hole"), "{missed:?}");
}

#[test]
fn a_limit_without_a_figure_for_the_board_is_not_measured() {
    let profile = run_custom(
        SIX_LAYERS,
        None,
        json!({
            "hole_to_edge": [{ "min_mm": 0.3, "max_copper_layers": 4 }],
            "silkscreen_line_width": [{ "min_mm": 0.1 }],
        }),
    );
    assert_eq!(checks_run(&profile), ["hole_overlap", "silkscreen"]);
    assert_eq!(profile["complete"], false);
    assert_eq!(
        reasons(&profile)["hole_to_edge"],
        "the profile has no figure for a 6-layer board with 1.00 oz copper"
    );
}

#[test]
fn a_side_whose_colour_has_no_figure_is_not_measured() {
    let green =
        json!({ "solder_mask_bridge": [{ "min_mm": 0.1, "solder_mask_colors": ["Green"] }] });
    // Black in front; the back's own colour is none a fab house names.
    let profile = run_custom(SHAPES, None, green.clone());
    let sides = &summary(&profile, "solder_mask_bridge")["sides"];
    assert_eq!(sides[0]["limit_mm"], Value::Null);
    assert_eq!(sides[1]["limit_mm"], 0.1);
    assert!(
        found(&profile, "solder_mask_bridge")
            .iter()
            .all(|f| f["issue"].as_str().unwrap().contains("on the back"))
    );
    assert_eq!(profile["complete"], false);
    assert!(reasons(&profile)["solder_mask_bridge"].ends_with("in black"));

    let profile = run_custom(SHAPES, Some("Red"), green);
    assert_eq!(checks_run(&profile), ["hole_overlap"]);
    assert!(reasons(&profile)["solder_mask_bridge"].ends_with("in red"));

    let any = json!({ "solder_mask_bridge": [{ "min_mm": 0.1 }] });
    let profile = run_custom(SHAPES, Some("Red"), any);
    let sides = &summary(&profile, "solder_mask_bridge")["sides"];
    assert_eq!(sides[0]["limit_applies_to"], "any colour");
    assert_eq!(profile["complete"], true);
}

/// The project's rule is then compared with nothing, not with a built-in fab's.
#[tokio::test]
async fn a_profile_without_a_track_width_says_it_was_not_compared() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let profile = dir.path().join("own.json");
    std::fs::write(&board, BOARD).unwrap();
    let file = json!({
        "schema_version": 1, "id": "own", "fab_house": "JLCPCB",
        "limits": { "silkscreen_line_width": [{ "min_mm": 0.01 }] },
    });
    std::fs::write(&profile, file.to_string()).unwrap();
    let (error, body) = audit(json!({"board": board, "profile_path": profile})).await;
    assert!(!error, "{body}");
    assert_eq!(reasons(&body["profile"])["track_width"], NOT_GIVEN);
    assert_eq!(body["diagnostics"], json!([]));
    assert_eq!(body["profile"]["complete"], true);
    let summary = body["summary"].as_str().unwrap();
    assert!(
        summary.contains("The own profile has no limit for track_width, clearance,"),
        "{summary}"
    );
}

#[tokio::test]
async fn a_profile_file_the_audit_cannot_use_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let good = write("good.toml", EXAMPLE);
    let typo = write("typo.toml", &EXAMPLE.replacen("min_mm", "min_m", 1));
    let four = write(
        "four.toml",
        &EXAMPLE.replacen("fab_house", "copper_layers = 4\nfab_house", 1),
    );
    for (arguments, kind, names) in [
        (
            json!({"profile_path": good, "profile": "jlcpcb_2layer"}),
            "invalid_argument",
            "profile_path",
        ),
        (
            json!({"profile_path": good, "fab_house": "jlcpcb"}),
            "invalid_argument",
            "profile_path",
        ),
        (
            json!({"profile_path": 5}),
            "invalid_argument",
            "profile_path",
        ),
        (
            json!({"profile_path": typo}),
            "malformed_file",
            "limits.track_width[0].min_m: unknown field",
        ),
        (
            json!({"profile_path": dir.path().join("gone.toml")}),
            "file_not_found",
            "gone.toml",
        ),
        (
            json!({"profile_path": four}),
            "invalid_argument",
            "4-layer limits, and this board has 2 copper layers",
        ),
    ] {
        let mut arguments = arguments;
        arguments["board"] = json!(board);
        let (error, refused) = audit(arguments).await;
        assert!(error, "{refused}");
        assert_eq!(refused["error"]["kind"], kind, "{refused}");
        assert!(refused.to_string().contains(names), "{refused}");
    }
}
