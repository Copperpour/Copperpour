use super::*;
use copperpour_sexp::parser::parse_sexp;

/// Saved by KiCad 10.0.8's pcbnew; see its README.
const BOARD: &str =
    include_str!("../../../copperpour-core/tests/fixtures/jlcpcb_profile_kicad10.kicad_pcb");
/// kicad-cli 10.0.8's DRC of `BOARD` under probe rules that report the actual
/// distance of every pad pair and hole pair closer than 1 mm.
const ORACLE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/jlcpcb_profile_kicad10.oracle-drc.json");

fn board() -> Board {
    read_board(&parse_sexp(BOARD).unwrap())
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
                .mask_pads
                .iter()
                .find(|pad| pad.front && near(pad.at, p))
                .unwrap_or_else(|| panic!("no front pad at {p:?}"))
        };
        let (a, b) = (find(items[0]), find(items[1]));
        let ours = gap(&a.shape, &b.shape);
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
    let profile = run(&parse_sexp(BOARD).unwrap(), None).unwrap();
    assert_eq!(profile["complete"], true);

    let overlaps = found(&profile, "hole_overlap");
    assert_eq!(overlaps.len(), 1, "{overlaps:?}");
    assert_eq!(overlaps[0]["component"], "H1:hole, H2:hole");
    assert_eq!(overlaps[0]["severity"], "warning");

    // H3/H4 at 0.3 mm (pad holes, 0.45 mm) and the vias at 0.15 mm (0.2 mm).
    let close = found(&profile, "hole_to_hole");
    assert_eq!(close.len(), 2, "{close:?}");
    let limits: Vec<f64> = close
        .iter()
        .map(|f| f["detail"]["limit_mm"].as_f64().unwrap())
        .collect();
    assert!(limits.contains(&PAD_HOLE_TO_HOLE_MM) && limits.contains(&VIA_HOLE_TO_HOLE_MM));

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
    assert!(thin[0]["component"].as_str().unwrap().contains("board"));
    assert_eq!(found(&profile, "silkscreen_text_height").len(), 1);
    assert_eq!(found(&profile, "silkscreen_text_thickness").len(), 1);
}

#[test]
fn black_mask_takes_the_wider_bridge_limit() {
    let profile = run(&parse_sexp(BOARD).unwrap(), Some("Black")).unwrap();
    let bridges = found(&profile, "solder_mask_bridge");
    let parts: Vec<&str> = bridges
        .iter()
        .map(|f| f["component"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["U1", "U2"], "{bridges:?}");
    for finding in bridges {
        assert!((finding["detail"]["bridge_mm"].as_f64().unwrap() - 0.1).abs() < 1e-6);
        assert_eq!(finding["detail"]["limit_mm"], MASK_BRIDGE_DARK_LIGHT_MM);
    }
}

#[test]
fn a_larger_board_expansion_narrows_every_bridge() {
    let wider = BOARD.replace(
        "(pad_to_mask_clearance 0.05)",
        "(pad_to_mask_clearance 0.06)",
    );
    assert_ne!(wider, BOARD);
    let profile = run(&parse_sexp(&wider).unwrap(), None).unwrap();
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
        .mask_pads
        .iter()
        .find(|p| p.owner == "U1" && p.number == "1")
        .unwrap();
    assert_eq!(pad1.expansion, 0.0);
    let pad2 = read
        .mask_pads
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
    let refused = run(&parse_sexp(four).unwrap(), None);
    assert!(refused.unwrap_err().contains("4 copper layers"));
}

#[test]
fn a_custom_pad_is_counted_as_not_measured() {
    let custom = BOARD.replacen("(pad \"1\" smd roundrect", "(pad \"1\" smd custom", 1);
    let read = read_board(&parse_sexp(&custom).unwrap());
    // The first such pad in the file is U2's.
    assert_eq!(read.unmeasured_pads.len(), 1, "{:?}", read.unmeasured_pads);
    assert!(read.unmeasured_pads[0].ends_with(":1"));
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
    assert_eq!(profiled["profile"]["source"]["page"], CAPABILITIES_URL);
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

#[test]
fn pads_whose_copper_touches_share_one_opening() {
    let pad = |number: &str, x: f64| MaskPad {
        owner: "U9".to_string(),
        number: number.to_string(),
        net: None,
        at: (x, 0.0),
        front: true,
        shape: Shape {
            core: vec![
                (x - 0.5, -0.5),
                (x + 0.5, -0.5),
                (x + 0.5, 0.5),
                (x - 0.5, 0.5),
            ],
            radius: 0.0,
        },
        expansion: 0.05,
    };
    let touching = Board {
        copper_layers: 2,
        mask_pads: vec![pad("1", 0.0), pad("2", 1.0)],
        ..Board::default()
    };
    assert!(check_mask_bridges(&touching, None).findings.is_empty());
    let apart = Board {
        copper_layers: 2,
        mask_pads: vec![pad("1", 0.0), pad("2", 1.15)],
        ..Board::default()
    };
    // 0.15 mm of copper less 2 x 0.05 mm: a 0.05 mm bridge.
    let found = check_mask_bridges(&apart, None).findings;
    assert_eq!(found.len(), 1);
    assert!((found[0]["detail"]["bridge_mm"].as_f64().unwrap() - 0.05).abs() < 1e-9);
}
