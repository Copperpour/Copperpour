//! `anchor_pin` and `repeat` of `batch_place_components` (#1789).
//!
//! The sheet is KiCad 10's own save of `worked_example_kicad10/after`; its
//! embedded definitions give the pin positions the expected origins use:
//! `Device:R` pin 1 at (0, 3.81), `Device:LED` pin 2 at (3.81, 0),
//! `ATtiny85V-10P` pin 6 at (15.24, 5.08) and `Device:Battery_Cell` pin 2 at
//! (0, -2.54), library Y up.

use super::structured_refusal_tests::{serve_tool, served_handler};
use super::*;

const SHEET: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/worked_example_kicad10/after/worked_example.kicad_sch"
);
const ROW_Y: f64 = 177.8;

fn sheet(source: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file("worked_example.kicad_sch", source)
}

fn row() -> Value {
    json!({"components": [
        {"lib_id": "Device:R", "reference": "R20", "anchor_pin": "1", "x": 50.8, "y": ROW_Y},
        {"lib_id": "Device:LED", "reference": "D20", "anchor_pin": "2", "rotation": 90,
         "x": 76.2, "y": ROW_Y},
        {"lib_id": "MCU_Microchip_ATtiny:ATtiny85V-10P", "reference": "U20", "anchor_pin": "6",
         "mirror": "y", "x": 101.6, "y": ROW_Y},
        {"lib_id": "Device:Battery_Cell", "reference": "BT20", "anchor_pin": "2",
         "x": 139.7, "y": ROW_Y}
    ]})
}

/// Saved origins of the symbols `reference` names, in file order.
fn origins(path: &std::path::Path, reference: &str) -> Vec<(f64, f64)> {
    cse::Schematic::load(path)
        .unwrap()
        .symbols
        .iter()
        .filter(|symbol| symbol.reference() == Some(reference))
        .map(cse::Symbol::position)
        .collect()
}

#[tokio::test]
async fn anchored_entries_put_their_pins_in_one_row() {
    let handler = served_handler().await;
    let (_dir, path) = sheet(SHEET);
    let (is_error, body) = serve_tool(&handler, "batch_place_components", &path, row()).await;
    assert!(!is_error, "{body}");

    for (index, (reference, pin, tip_x, origin)) in [
        ("R20", "1", 50.8, (50.8, 181.61)),
        ("D20", "2", 76.2, (76.2, 181.61)),
        ("U20", "6", 101.6, (116.84, 182.88)),
        ("BT20", "2", 139.7, (139.7, 175.26)),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(origins(&path, reference), [origin], "{reference}: {body}");
        assert_eq!(
            body["placed"][index]["anchor_pin"],
            json!({"pin_number": pin, "x": tip_x, "y": ROW_Y}),
            "{body}"
        );
    }

    let pin = |index: usize| {
        json!({"symbol_uuid": body["placed"][index]["uuid"],
               "pin_number": body["placed"][index]["anchor_pin"]["pin_number"]})
    };
    let pairs: Vec<Value> = (1..4)
        .map(|index| json!({"a": pin(0), "b": pin(index), "alignment": "row"}))
        .collect();
    let (is_error, check) = serve_tool(
        &handler,
        "check_placement",
        &path,
        json!({"alignment_pairs": pairs}),
    )
    .await;
    assert!(!is_error, "{check}");
    assert_eq!(check["alignment_pair_count"], 3, "{check}");
    assert_eq!(check["misaligned_pairs"], json!([]), "{check}");
}

#[tokio::test]
async fn repeat_places_an_even_pitch_and_counts_the_reference_up() {
    let handler = served_handler().await;
    let (_dir, path) = sheet(SHEET);
    let (is_error, body) = serve_tool(
        &handler,
        "batch_place_components",
        &path,
        json!({"components": [
            {"lib_id": "Device:R", "reference": "R20", "anchor_pin": "1",
             "x": 101.6, "y": ROW_Y, "repeat": {"count": 5, "dx": 10}},
            {"lib_id": "Device:LED", "x": 203.2, "y": 25.4,
             "repeat": {"count": 2, "dy": -12.7}},
            {"lib_id": "Device:R", "reference": "R030", "x": 228.6, "y": 25.4}
        ]}),
    )
    .await;
    assert!(!is_error, "{body}");

    for (reference, x) in [
        ("R20", 101.6),
        ("R21", 111.76),
        ("R22", 121.92),
        ("R23", 132.08),
        ("R24", 142.24),
    ] {
        assert_eq!(origins(&path, reference), [(x, 181.61)], "{body}");
    }
    assert_eq!(origins(&path, "D?"), [(203.2, 25.4), (203.2, 12.7)]);
    // Only later copies are renumbered: a given reference keeps its spelling.
    assert_eq!(origins(&path, "R030"), [(228.6, 25.4)], "{body}");
    assert_eq!(body["placed_count"], 8, "{body}");
    assert_eq!(body["outcome"]["requested"], 8, "{body}");
    assert_eq!(body["outcome"]["completed"], 8, "{body}");
}

#[tokio::test]
async fn stacked_pins_with_one_number_anchor_as_one_point() {
    let handler = served_handler().await;
    let (before_r_pins, r_pins) = SHEET.split_once("(symbol \"R_1_1\"").unwrap();
    let stacked = format!(
        "{before_r_pins}(symbol \"R_1_1\"{}",
        r_pins
            .replacen("(at 0 -3.81 90)", "(at 0 3.81 270)", 1)
            .replacen("(number \"2\"", "(number \"1\"", 1)
    );
    let (_dir, path) = sheet(&stacked);
    let (is_error, body) = serve_tool(
        &handler,
        "batch_place_components",
        &path,
        json!({"components": [
            {"lib_id": "Device:R", "reference": "R20", "anchor_pin": "1", "x": 50.8, "y": ROW_Y}
        ]}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(origins(&path, "R20"), [(50.8, 181.61)], "{body}");
}

#[tokio::test]
async fn a_refused_copy_leaves_out_its_whole_entry_only() {
    let handler = served_handler().await;
    let (_dir, path) = sheet(SHEET);
    let (is_error, body) = serve_tool(
        &handler,
        "batch_place_components",
        &path,
        // The sheet already holds MK1, the second of these copies.
        json!({"components": [
            {"lib_id": "Device:Microphone_Condenser", "reference": "MK0",
             "x": 101.6, "y": ROW_Y, "repeat": {"count": 3, "dx": 12.7}},
            {"lib_id": "Device:LED", "reference": "D20", "x": 50.8, "y": ROW_Y}
        ]}),
    )
    .await;
    assert!(!is_error, "{body}");

    assert_eq!(origins(&path, "MK0"), [], "{body}");
    assert_eq!(origins(&path, "D20"), [(50.8, ROW_Y)], "{body}");
    assert_eq!(body["failures"][0]["kind"], "invalid_argument", "{body}");
    let message = body["failures"][0]["message"].as_str().unwrap();
    assert!(message.contains("'MK1' is already placed"), "{message}");
    assert!(
        message.ends_with("None of this entry's 3 copies was placed."),
        "{message}"
    );
    assert_eq!(body["outcome"]["status"], "partial", "{body}");
    assert_eq!(body["outcome"]["requested"], 4, "{body}");
    assert_eq!(body["outcome"]["completed"], 1, "{body}");
    assert_eq!(body["outcome"]["failed"], 3, "{body}");
    assert_eq!(body["outcome"]["retry"]["item_indexes"], json!([0]));
}

#[tokio::test]
async fn anchor_and_repeat_refusals_write_nothing() {
    let handler = served_handler().await;
    let (before_r_pins, r_pins) = SHEET.split_once("(symbol \"R_1_1\"").unwrap();
    // A custom symbol can give two pins one number.
    let shared_number = format!(
        "{before_r_pins}(symbol \"R_1_1\"{}",
        r_pins.replacen("(number \"2\"", "(number \"1\"", 1)
    );
    // The editor writes this decoded token bare, so the candidate cannot be read.
    let unreadable = SHEET.replacen(
        "(lib_id \"Device:R\")",
        "(lib_id \"Device:R\") (mirror \"(\")",
        1,
    );
    let resistor = |extra: Value| {
        let mut entry = json!({"lib_id": "Device:R", "x": 50.8, "y": ROW_Y});
        entry
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        entry
    };
    for (source, entry, kind, diagnostic) in [
        (
            SHEET,
            resistor(json!({"anchor_pin": "9"})),
            "invalid_argument",
            "'9' is not a pin of Device:R unit 1, which has '1', '2'",
        ),
        (
            SHEET,
            resistor(json!({"repeat": {"count": 2, "dx": 0.5}})),
            "invalid_argument",
            "dx and dy both snap to 0",
        ),
        (
            &shared_number,
            resistor(json!({"anchor_pin": "1"})),
            "ambiguous_target",
            "Device:R unit 1 has pin '1' at 2 positions",
        ),
        (
            &unreadable,
            resistor(json!({"anchor_pin": "1"})),
            "plan_blocked",
            "the placed symbol's pins could not be read",
        ),
    ] {
        let (_dir, path) = sheet(source);
        let (is_error, body) = serve_tool(
            &handler,
            "batch_place_components",
            &path,
            json!({"components": [entry]}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["failures"][0]["kind"], kind, "{body}");
        let message = body["failures"][0]["message"].as_str().unwrap();
        assert!(message.contains(diagnostic), "{message}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source, "{kind}");
    }
}

/// KiCad's netlister is the oracle for where the anchored tips are: a wire
/// along the row joins exactly those four pins.
#[tokio::test]
#[ignore = "needs an installed KiCad 10 kicad-cli"]
async fn kicad_netlist_joins_the_anchored_row_on_one_wire() {
    let handler = served_handler().await;
    let (_dir, path) = sheet(SHEET);
    for (tool, arguments) in [
        (
            "add_wire",
            json!({"x1": 40.64, "y1": ROW_Y, "x2": 152.4, "y2": ROW_Y}),
        ),
        (
            "add_schematic_net_label",
            json!({"net": "ROW", "x": 40.64, "y": ROW_Y}),
        ),
        ("batch_place_components", row()),
    ] {
        let (is_error, body) = serve_tool(&handler, tool, &path, arguments).await;
        assert!(!is_error, "{tool}: {body}");
    }

    let output = path.with_extension("net");
    let cli = crate::kicad_install::find_cli("kicad-cli").expect("installed kicad-cli");
    // A KiCad configuration of its own, set for the child process only, so the
    // test neither reads nor writes the user's KiCad settings.
    let config = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(cli)
        .env("KICAD_CONFIG_HOME", config.path())
        .args(["sch", "export", "netlist", "--format", "kicadsexpr"])
        .arg("--output")
        .arg(&output)
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success(), "kicad-cli: {status}");
    let netlist = copperpour_sexp::parse_sexp(&std::fs::read_to_string(output).unwrap()).unwrap();
    let net = netlist
        .find("nets")
        .unwrap()
        .find_all("net")
        .into_iter()
        .find(|net| net.find_str("name") == Some("/ROW"))
        .expect("ROW in KiCad's netlist");
    let pins: BTreeSet<_> = net
        .find_all("node")
        .into_iter()
        .map(|node| (node.find_str("ref").unwrap(), node.find_str("pin").unwrap()))
        .collect();
    assert_eq!(
        pins,
        BTreeSet::from([("BT20", "2"), ("D20", "2"), ("R20", "1"), ("U20", "6")])
    );
}
