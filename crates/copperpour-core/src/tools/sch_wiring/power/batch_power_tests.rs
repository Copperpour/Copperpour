//! `batch_add_power_symbol`, and `add_power_symbol` declining a pin already
//! on its rail (#856). Pin points are KiCad's ERC positions; see
//! `tests/fixtures/power_rows_kicad10.README.md`.

use copperpour_schematic_editor as cse;
use copperpour_sexp::{parser::parse_sexp, schematic::extract_wires};
use serde_json::json;

use crate::tools::ServerConfig;

const SHEET: &str = include_str!("../../../../tests/fixtures/power_rows_kicad10.kicad_sch");

type Seg = ((f64, f64), (f64, f64));

fn sheet(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("power_rows_kicad10.kicad_sch");
    std::fs::write(&path, SHEET).unwrap();
    path
}

pub(crate) async fn handler() -> crate::mcp::handler::McpHandler {
    crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds")
}

pub(crate) async fn serve(
    handler: &crate::mcp::handler::McpHandler,
    tool: &str,
    path: &std::path::Path,
    mut arguments: serde_json::Value,
) -> serde_json::Value {
    arguments["schematic"] = json!(path.display().to_string());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 856,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    let mut body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    body["is_error"] = json!(result["isError"] == json!(true));
    body
}

pub(crate) fn pins(list: &[&str]) -> serde_json::Value {
    json!(list
        .iter()
        .map(|p| {
            let (reference, pin) = p.split_once('.').unwrap();
            json!({"reference": reference, "pin_number": pin})
        })
        .collect::<Vec<_>>())
}

/// Each group's pins as `REF.PIN`, sorted and comma-joined, with the
/// committed point and rotation of its symbol and whether it was joined.
fn groups(
    path: &std::path::Path,
    body: &serde_json::Value,
) -> Vec<(String, bool, (f64, f64, f64))> {
    let sch = cse::Schematic::load(path).unwrap();
    let mut out: Vec<_> = body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let mut names: Vec<String> = g["pins"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    format!(
                        "{}.{}",
                        p["reference"].as_str().unwrap(),
                        p["pin_number"].as_str().unwrap()
                    )
                })
                .collect();
            names.sort();
            let symbol = sch
                .symbols
                .iter()
                .find(|s| Some(s.uuid.as_str()) == g["symbol"]["uuid"].as_str())
                .expect("the group's symbol is in the committed file");
            (
                names.join(","),
                g["joined"].as_bool().unwrap(),
                (symbol.at.x, symbol.at.y, symbol.at.rotation.unwrap_or(0.0)),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn sorted_groups(
    mut expected: Vec<(&str, bool, (f64, f64, f64))>,
) -> Vec<(String, bool, (f64, f64, f64))> {
    expected.sort_by(|a, b| a.0.cmp(b.0));
    expected
        .into_iter()
        .map(|(n, j, s)| (n.to_owned(), j, s))
        .collect()
}

/// Committed wires, each written low end first, sorted.
fn wires_in(path: &std::path::Path) -> Vec<Seg> {
    let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    sorted_segs(
        extract_wires(&tree)
            .into_iter()
            .map(|w| ((w.x1, w.y1), (w.x2, w.y2)))
            .collect(),
    )
}

fn sorted_segs(segs: Vec<Seg>) -> Vec<Seg> {
    let mut segs: Vec<Seg> = segs
        .into_iter()
        .map(|(a, b)| {
            if (a.0, a.1) <= (b.0, b.1) {
                (a, b)
            } else {
                (b, a)
            }
        })
        .collect();
    segs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    segs
}

fn junctions_in(path: &std::path::Path) -> Vec<(f64, f64)> {
    let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut j = copperpour_sexp::schematic::extract_junctions(&tree);
    j.sort_by(|a, b| a.partial_cmp(b).unwrap());
    j
}

#[tokio::test]
async fn a_row_shares_one_symbol_and_every_other_pin_keeps_its_own() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "GND", "pins": pins(&[
            "U1.23", "U1.35", "U1.47", "U1.8", "C1.2", "C2.2", "C3.2", "C4.2",
            "C7.2", "C8.2", "R1.1", "R1.2", "C5.2", "C6.2",
        ])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    // The README's case table: (pins, joined, symbol point and rotation).
    let expected = sorted_groups(vec![
        // Stacked VSS pins and VSSA 2.54 mm away: one bar.
        ("U1.23,U1.35,U1.47,U1.8", true, (101.6, 132.08, 0.0)),
        ("C1.2,C2.2,C3.2", true, (147.32, 146.05, 0.0)),
        // 20.32 mm from C3, past max_gap.
        ("C4.2", false, (175.26, 146.05, 0.0)),
        // Same row as C8.2, facing the other way.
        ("C7.2", false, (195.58, 146.05, 0.0)),
        ("C8.2", false, (203.2, 140.97, 180.0)),
        ("R1.1", false, (133.35, 63.5, 0.0)),
        ("R1.2", false, (146.05, 63.5, 0.0)),
        // Their bar would run through the BLOCK label.
        ("C5.2", false, (139.7, 176.53, 0.0)),
        ("C6.2", false, (147.32, 176.53, 0.0)),
    ]);
    assert_eq!(groups(&path, &body), expected, "{body}");
    assert_eq!(
        wires_in(&path),
        sorted_segs(vec![
            ((101.6, 129.54), (101.6, 132.08)),
            ((104.14, 129.54), (104.14, 132.08)),
            ((101.6, 132.08), (104.14, 132.08)),
            ((139.7, 143.51), (139.7, 146.05)),
            ((147.32, 143.51), (147.32, 146.05)),
            ((154.94, 143.51), (154.94, 146.05)),
            ((139.7, 146.05), (154.94, 146.05)),
            ((175.26, 143.51), (175.26, 146.05)),
            ((195.58, 143.51), (195.58, 146.05)),
            ((203.2, 143.51), (203.2, 140.97)),
            ((135.89, 63.5), (133.35, 63.5)),
            ((143.51, 63.5), (146.05, 63.5)),
            ((139.7, 173.99), (139.7, 176.53)),
            ((147.32, 173.99), (147.32, 176.53)),
        ])
    );
    // The middle cap's stub meets the bar mid-span; the U1 bar's symbol
    // sits on its corner, beside the stub and the bar.
    assert_eq!(junctions_in(&path), vec![(101.6, 132.08), (147.32, 146.05)]);
}

/// The case #376 was filed for: with two pins the symbol takes the first
/// stub's end, a corner of the bar.
#[tokio::test]
async fn a_two_pin_bar_dots_the_corner_its_symbol_sits_on() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "GND", "pins": pins(&["C1.2", "C2.2"])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    assert_eq!(
        groups(&path, &body),
        sorted_groups(vec![("C1.2,C2.2", true, (139.7, 146.05, 0.0))])
    );
    assert_eq!(
        wires_in(&path),
        sorted_segs(vec![
            ((139.7, 143.51), (139.7, 146.05)),
            ((147.32, 143.51), (147.32, 146.05)),
            ((139.7, 146.05), (147.32, 146.05)),
        ])
    );
    assert_eq!(junctions_in(&path), vec![(139.7, 146.05)]);
    assert_eq!(
        body["junctions_added"],
        json!([{"x": 139.7, "y": 146.05}]),
        "{body}"
    );
}

#[tokio::test]
async fn an_ic_supply_row_gets_a_dot_at_every_inner_stub() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "+3V3", "pins": pins(&["U1.1", "U1.24", "U1.36", "U1.48", "U1.9"])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    assert_eq!(
        groups(&path, &body),
        sorted_groups(vec![(
            "U1.1,U1.24,U1.36,U1.48,U1.9",
            true,
            (101.6, 45.72, 0.0)
        )])
    );
    let mut expected: Vec<Seg> = [96.52, 99.06, 101.6, 104.14, 106.68]
        .into_iter()
        .map(|x| ((x, 45.72), (x, 48.26)))
        .collect();
    expected.push(((96.52, 45.72), (106.68, 45.72)));
    assert_eq!(wires_in(&path), sorted_segs(expected));
    assert_eq!(
        junctions_in(&path),
        vec![(99.06, 45.72), (101.6, 45.72), (104.14, 45.72)]
    );
}

#[tokio::test]
async fn a_bar_that_would_touch_a_label_is_not_drawn() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "GND", "pins": pins(&["C5.2", "C6.2"])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    for group in body["groups"].as_array().unwrap() {
        assert_eq!(
            group["not_joined_reason"], "a wire would touch a label at (143.51, 176.53)",
            "{body}"
        );
    }
    assert_eq!(
        groups(&path, &body),
        sorted_groups(vec![
            ("C5.2", false, (139.7, 176.53, 0.0)),
            ("C6.2", false, (147.32, 176.53, 0.0)),
        ])
    );
    assert_eq!(
        wires_in(&path),
        sorted_segs(vec![
            ((139.7, 173.99), (139.7, 176.53)),
            ((147.32, 173.99), (147.32, 176.53)),
        ])
    );
}

#[tokio::test]
async fn max_gap_decides_who_joins() {
    let handler = handler().await;
    // (max_gap, groups). C1..C3 are 7.62 mm apart and C4 20.32 from C3.
    let cases = [
        (
            7.62,
            vec![
                ("C1.2,C2.2,C3.2", true, (147.32, 146.05, 0.0)),
                ("C4.2", false, (175.26, 146.05, 0.0)),
            ],
        ),
        (
            7.6,
            vec![
                ("C1.2", false, (139.7, 146.05, 0.0)),
                ("C2.2", false, (147.32, 146.05, 0.0)),
                ("C3.2", false, (154.94, 146.05, 0.0)),
                ("C4.2", false, (175.26, 146.05, 0.0)),
            ],
        ),
        // Four stubs: the symbol takes the second, nearest the middle.
        (
            20.32,
            vec![("C1.2,C2.2,C3.2,C4.2", true, (147.32, 146.05, 0.0))],
        ),
    ];
    for (max_gap, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "max_gap": max_gap,
                   "pins": pins(&["C1.2", "C2.2", "C3.2", "C4.2"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{max_gap}: {body}");
        assert_eq!(
            groups(&path, &body),
            sorted_groups(expected),
            "max_gap {max_gap}"
        );
    }
}

/// The case #856 was filed for: VSS pins 23, 35 and 47 are stacked.
#[tokio::test]
async fn a_stacked_pin_already_on_the_rail_gets_no_second_symbol() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let first = serve(
        &handler,
        "add_power_symbol",
        &path,
        json!({"power_net": "GND", "reference": "U1", "pin_number": "23"}),
    )
    .await;
    assert_eq!(first["is_error"], json!(false), "{first}");
    let after_first = std::fs::read_to_string(&path).unwrap();

    let again = serve(
        &handler,
        "add_power_symbol",
        &path,
        json!({"power_net": "GND", "reference": "U1", "pin_number": "35"}),
    )
    .await;
    assert_eq!(again["is_error"], json!(false), "{again}");
    assert_eq!(again["already_connected"], json!(true), "{again}");
    assert_eq!(again["existing_reference"], first["reference"], "{again}");
    assert_eq!(
        (again["x"].as_f64(), again["y"].as_f64()),
        (Some(101.6), Some(129.54))
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after_first);

    // The batch skips it too, and still serves the pin beside it.
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "GND", "pins": pins(&["U1.47", "U1.8"])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    assert_eq!(
        body["already_connected"][0]["pins"],
        pins(&["U1.47"]),
        "{body}"
    );
    assert_eq!(
        body["already_connected"][0]["existing_reference"],
        first["reference"]
    );
    assert_eq!(
        groups(&path, &body),
        sorted_groups(vec![("U1.8", false, (104.14, 132.08, 0.0))])
    );
}

/// C2 reaches the rail through the bar, not through a symbol on its pin.
#[tokio::test]
async fn a_pin_wired_to_the_rail_gets_no_second_symbol() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path());
    let body = serve(
        &handler,
        "batch_add_power_symbol",
        &path,
        json!({"power_net": "GND", "pins": pins(&["C1.2", "C2.2", "C3.2"])}),
    )
    .await;
    assert_eq!(body["is_error"], json!(false), "{body}");
    let bar_symbol = body["groups"][0]["symbol"]["reference"].clone();
    let after_batch = std::fs::read_to_string(&path).unwrap();

    let again = serve(
        &handler,
        "add_power_symbol",
        &path,
        json!({"power_net": "GND", "reference": "C1", "pin_number": "2"}),
    )
    .await;
    assert_eq!(again["already_connected"], json!(true), "{again}");
    // The nearest GND symbol, not the one placed elsewhere on the sheet.
    assert_eq!(again["existing_reference"], bar_symbol, "{again}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after_batch);

    // A different rail is not "already connected".
    let other = serve(
        &handler,
        "add_power_symbol",
        &path,
        json!({"power_net": "+3V3", "reference": "C1", "pin_number": "2", "stub_length": 0}),
    )
    .await;
    assert_eq!(other["is_error"], json!(false), "{other}");
    assert!(other["already_connected"].is_null(), "{other}");
}

#[tokio::test]
async fn refusals_write_nothing() {
    let handler = handler().await;
    // (arguments, kind, field or target)
    let cases = [
        (
            json!({"pins": pins(&["C1.2", "C9.2"])}),
            "stale_target",
            "C9 pin 2",
        ),
        (
            json!({"pins": pins(&["C1.2", "C1.7"])}),
            "stale_target",
            "C1 pin 7",
        ),
        (
            json!({"pins": pins(&["C1.2", "C2.2"]), "stub_length": 1.0}),
            "invalid_argument",
            "stub_length",
        ),
        (
            json!({"pins": pins(&["C1.2"]), "stub_length": 0}),
            "invalid_argument",
            "stub_length",
        ),
        (json!({"pins": []}), "invalid_argument", "pins"),
    ];
    for (mut arguments, kind, subject) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        arguments["power_net"] = json!("GND");
        let refused = serve(&handler, "batch_add_power_symbol", &path, arguments.clone()).await;
        assert_eq!(refused["is_error"], json!(true), "{arguments}: {refused}");
        let error = &refused["error"];
        assert_eq!(error["kind"], kind, "{arguments}: {refused}");
        let named = if kind == "invalid_argument" {
            &error["field"]
        } else {
            &error["target"]
        };
        assert_eq!(named, subject, "{arguments}: {refused}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            SHEET,
            "{arguments} wrote"
        );
    }
}
