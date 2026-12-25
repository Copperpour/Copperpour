//! Routes that pass within 0.01 mm of another net. KiCad's netlists of the
//! fixture and of each drawn route are in the fixture's README.

use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_sexp::schematic::extract_junctions;
use copperpour_tool_api::test_support::{read_fixture, temp_file};
use serde_json::{Value, json};

type Point = (f64, f64);
type Pin = (&'static str, &'static str, Point);
const TOOLS: [&str; 3] = [
    "connect_pins",
    "batch_connect_pins",
    "add_schematic_connection",
];
const BOTH_CORNERS: [Pin; 2] = [("R12", "2", (38.1, 118.11)), ("R13", "1", (63.5, 130.81))];

/// The reply of `tool` for the pair, and the dots the sheet gained, or `None`
/// when its bytes did not change.
async fn draw(tool: &str, [a, b]: [Pin; 2], detour: bool) -> (Value, Option<Vec<Point>>) {
    let source = read_fixture("route_near_misses_kicad10.kicad_sch");
    let (_dir, path) = temp_file("sheet.kicad_sch", &source);
    let mut pair = json!({ "ref1": a.0, "pin1": a.1, "ref2": b.0, "pin2": b.1 });
    let mut args = match tool {
        "connect_pins" => pair.take(),
        "batch_connect_pins" => json!({ "connections": [pair] }),
        _ => json!({ "x1": a.2.0, "y1": a.2.1, "x2": b.2.0, "y2": b.2.1 }),
    };
    if detour {
        args["detour"] = json!(true);
    }
    let body = serve(&handler().await, tool, &path, args).await;
    let saved = std::fs::read_to_string(&path).unwrap();
    let dots = || {
        let mut dots = extract_junctions(&copperpour_sexp::parse_sexp(&saved).unwrap());
        dots.retain(|&dot| dot != (241.3, 118.115)); // the fixture's own
        dots
    };
    (body, (saved != source).then(dots))
}

#[tokio::test]
async fn a_route_joins_and_dots_only_its_own_pins() {
    let cases: [([Pin; 2], &[Point], &[Point]); 7] = [
        // R3's wire ends 0.005 mm inside the other corner.
        (
            [("R1", "2", (38.1, 54.61)), ("R2", "1", (63.5, 67.31))],
            &[(38.1, 54.61), (38.1, 67.31), (63.5, 67.31)],
            &[],
        ),
        // The corner lies on R23's wire, whose own corner is 0.005 mm above it.
        (
            [("R21", "2", (228.6, 54.61)), ("R22", "1", (254.0, 67.31))],
            &[(228.6, 54.61), (228.6, 67.31), (254.0, 67.31)],
            &[],
        ),
        // The other corner lies on the 45 degree wire of R34 and R35.
        (
            [("R32", "2", (165.1, 156.21)), ("R33", "1", (190.5, 168.91))],
            &[(165.1, 156.21), (165.1, 168.91), (190.5, 168.91)],
            &[],
        ),
        // R10's wire runs down through the corner, so the route starts there.
        // KiCad 11 alone already joins R10 to R11, through that T.
        (
            [("R10", "2", (170.18, 49.535)), ("R8", "2", (165.1, 54.61))],
            &[(170.18, 54.61), (165.1, 54.61)],
            &[(170.18, 54.61)],
        ),
        // The other elbow crosses R10's wire.
        (
            [("R8", "2", (165.1, 54.61)), ("R9", "1", (190.5, 67.31))],
            &[(165.1, 54.61), (165.1, 67.31), (190.5, 67.31)],
            &[],
        ),
        // R18's wire ends as R3's does, on the net of the pair.
        (
            [("R16", "2", (101.6, 118.11)), ("R17", "1", (127.0, 130.81))],
            &[(101.6, 118.11), (127.0, 118.11), (127.0, 130.81)],
            &[(127.0, 118.11)],
        ),
        // Wires on no pin: ending on the first leg and its corner, and along the leg.
        (
            [("R19", "2", (165.1, 118.11)), ("R20", "1", (190.5, 130.81))],
            &[(165.1, 118.11), (190.5, 118.11), (190.5, 130.81)],
            &[(172.72, 118.11), (190.5, 118.11)],
        ),
    ];
    for (pair, path, dots) in cases {
        for tool in TOOLS {
            let (body, saved_dots) = draw(tool, pair, false).await;
            let route = body["routes"].get(0).unwrap_or(&body);
            assert_eq!(route["path"], json!(path), "{tool}: {body}");
            assert_eq!(saved_dots.as_deref(), Some(dots), "{tool}: {body}");
        }
    }
}

#[tokio::test]
async fn a_route_beside_a_t_of_another_net_writes_no_dot() {
    // The wires of R10 and R11 form the T 0.005 mm below the route.
    let ends = [("R8", "2", (165.1, 54.61)), ("", "", (190.5, 54.61))];
    let (body, saved_dots) = draw("add_schematic_connection", ends, false).await;
    assert_eq!(saved_dots.as_deref(), Some(&[][..]), "{body}");
}

#[tokio::test]
async fn a_route_another_net_touches_without_a_dot_is_refused() {
    // Each with pins KiCad 11 alone would join: a wire of theirs runs along the
    // route, the pin is on it, a wire end is on it beside a dot, and a bare wire
    // leads from the route to a wire and a pin.
    let blocked: [([Pin; 2], &[&str]); 5] = [
        (
            [("R4", "2", (101.6, 54.61)), ("R5", "2", (127.01, 54.61))],
            &["R6 pin 1 at (104.145, 62.23)"],
        ),
        (BOTH_CORNERS, &["R15 pin 1 at (38.105, 130.81)"]),
        (
            [("R24", "2", (228.6, 118.11)), ("R25", "2", (254.0, 118.11))],
            &["R26 pin 2 at (241.3, 110.49)"],
        ),
        (
            [("R27", "2", (38.1, 165.1)), ("R28", "2", (63.5, 165.1))],
            &[
                "R29 pin 1 at (45.72, 172.72)",
                "R31 pin 1 at (50.8, 168.91)",
            ],
        ),
        // R38's wire stops one KiCad unit short of the route.
        (
            [("R36", "2", (228.6, 165.1)), ("R37", "2", (254.0, 165.1))],
            &["R38 pin 2 at (241.3, 157.4799)"],
        ),
    ];
    for (pair, joined) in blocked {
        for tool in TOOLS {
            let (body, saved_dots) = draw(tool, pair, false).await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
            let reasons = body["error"]["reasons"].to_string();
            let why = "in KiCad 11, which needs no junction dot";
            assert!(
                joined.iter().all(|pin| reasons.contains(pin)) && reasons.contains(why),
                "{tool}: {body}"
            );
            assert_eq!(saved_dots, None, "{tool}");
        }
    }
    let (body, saved_dots) = draw("connect_pins", BOTH_CORNERS, true).await;
    let around = [
        (38.1, 118.11),
        (38.1, 119.38),
        (63.5, 119.38),
        (63.5, 130.81),
    ];
    assert_eq!(body["path"], json!(around), "{body}");
    assert_eq!(saved_dots, Some(vec![]));
}
