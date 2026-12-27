//! KiCad draws one body style of a placed symbol. Another style in the library
//! symbol must not change what a tool reports or writes.

use crate::test_support::{read_fixture, temp_file, with_unplaced_body_style};
use crate::tools::sch_wiring::test_support::{handler, serve};
use serde_json::{Value, json};

/// `tool`'s replies for the fixture without and with an unplaced body style.
async fn replies(fixture: &str, tool: &str, args: Value) -> [Value; 2] {
    let handler = handler().await;
    let stock = read_fixture(fixture);
    let styled = with_unplaced_body_style(&stock);
    let mut replies = [Value::Null, Value::Null];
    for (sheet, reply) in [stock, styled].into_iter().zip(&mut replies) {
        let name = fixture.rsplit('/').next().unwrap();
        let (_dir, path) = temp_file(name, sheet);
        std::fs::write(path.with_extension("kicad_pro"), "{}").unwrap();
        *reply = serve(&handler, tool, &path, args.clone()).await;
        assert_eq!(reply["is_error"], false, "{reply}");
    }
    replies
}

const ELBOWS: &str = "route_elbows_kicad10.kicad_sch";

#[tokio::test]
async fn overlap_checks_measure_only_the_placed_body_style() {
    for tool in ["check_schematic_overlaps", "check_placement"] {
        let [stock, styled] = replies(ELBOWS, tool, json!({})).await;
        assert_eq!(styled["overlaps"], stock["overlaps"], "{tool}");
    }
}

#[tokio::test]
async fn layout_bounds_cover_only_the_placed_body_style() {
    let [stock, styled] = replies(ELBOWS, "get_schematic_layout", json!({})).await;
    assert_eq!(styled["components"], stock["components"]);
}

#[tokio::test]
async fn field_offers_ignore_an_unplaced_body_style() {
    let lanes = "direct_lanes_kicad10/direct_lanes.kicad_sch";
    let [stock, styled] = replies(lanes, "autoplace_schematic_fields", json!({})).await;
    let offers = |reply: &Value| {
        let mut symbols = reply["symbols"].clone();
        for symbol in symbols.as_array_mut().unwrap() {
            for field in symbol["fields"].as_array_mut().unwrap() {
                // It names the sheet's revision.
                field.as_object_mut().unwrap().remove("approval");
            }
        }
        symbols
    };
    assert_eq!(offers(&styled), offers(&stock));
}

#[tokio::test]
async fn a_power_symbol_is_turned_for_its_placed_body_style() {
    let power = "power_orientation_kicad10/power_orientation.kicad_sch";
    let args = json!({"power_net": "+3V3", "reference": "J4", "pin_number": "1"});
    let [stock, styled] = replies(power, "add_power_symbol", args).await;
    for key in ["rotation", "x", "y"] {
        assert_eq!(styled[key], stock[key], "{key}: {styled}");
    }
}

/// U4 is a 74LS00 with the same pins in both styles. KiCad's netlist has each
/// of its three pins once, alone on its net.
#[tokio::test]
async fn a_stock_gate_has_each_pin_once_and_its_open_pins_are_found() {
    let handler = handler().await;
    let sheet = "pin_net_names_kicad10.kicad_sch";
    let (_dir, path) = temp_file(sheet, read_fixture(sheet));
    let numbers = |pins: &Value, key: &str| -> Vec<String> {
        let pins = pins.as_array().unwrap().iter();
        pins.map(|pin| pin[key].as_str().unwrap().to_owned())
            .collect()
    };
    let gate = json!({"reference": "U4"});

    let located = serve(&handler, "get_schematic_pin_locations", &path, gate).await;
    assert_eq!(numbers(&located["pins"], "number"), ["1", "2", "3"]);
    let only = json!({"references": ["U4"]});
    let open = serve(&handler, "validate_component_connections", &path, only).await;
    assert_eq!(numbers(&open["unconnected_pins"], "pin"), ["1", "2", "3"]);

    let alone = json!({"net": "ALONE", "reference": "U4", "pin_number": "1"});
    serve(&handler, "connect_to_net", &path, alone).await;
    let single = serve(&handler, "find_single_pin_nets", &path, json!({})).await;
    let nets = single["nets"].as_array().unwrap();
    let alone = nets.iter().find(|net| net["net"] == "ALONE");
    assert_eq!(alone.expect("ALONE has one pin")["pin_count"], 1);
}

/// The second body style of IC1, a TL072CD, swaps the inputs of each amplifier.
/// KiCad's netlist has only pins 3, 6 and 7 of IC1 on `vbias`.
#[tokio::test]
async fn an_op_amp_with_swapped_inputs_in_its_other_style_keeps_its_nets() {
    let sheet = "multichannel_mixer.kicad_sch";
    let (_dir, path) = temp_file(sheet, read_fixture(sheet));
    let args = json!({"net": "vbias"});
    let net = serve(&handler().await, "get_net_connections", &path, args).await;
    let pins = net["pins"].as_array().unwrap().iter();
    let mut pins: Vec<_> = pins
        .filter(|pin| pin["reference"] == "IC1")
        .map(|pin| pin["pin"].as_str().unwrap())
        .collect();
    pins.sort_unstable();
    assert_eq!(pins, ["3", "6", "7"], "{net}");
}

/// `text` with a second body style in symbol `name`, which has pin 1 7.62 mm
/// left of and 5.08 mm above the origin, away from where style 1 has it.
fn with_moved_pin(text: &str, name: &str, pin: &str) -> String {
    let units = text.find(&format!("(symbol \"{name}_")).unwrap();
    let (before, after) = text.split_at(units);
    format!(
        "{before}(body_styles demorgan)
        (symbol \"{name}_1_2\" (pin {pin} line (at -7.62 5.08 0) (length 2.54)
            (name \"VCC\") (number \"1\")))\n{after}"
    )
}

/// `ELBOWS` with `items` drawn on it.
fn elbows_with(items: &str) -> String {
    let sheet =
        read_fixture(ELBOWS).replace(r#"(project """#, r#"(project "route_elbows_kicad10""#);
    format!("{}{items})\n", sheet.trim_end().strip_suffix(')').unwrap())
}

/// The undrawn pin 1 of each placed symbol lies where two nets cross undotted.
#[tokio::test]
async fn a_pin_of_another_body_style_joins_no_crossing_wires() {
    let handler = handler().await;
    let crossing = elbows_with(
        r#"(wire (pts (xy 200.66 71.12) (xy 241.3 71.12)) (uuid "00000000-0000-4000-8000-000000000001"))
           (wire (pts (xy 220.98 50.8) (xy 220.98 91.44)) (uuid "00000000-0000-4000-8000-000000000002"))
           (label "H" (at 200.66 71.12 0) (uuid "00000000-0000-4000-8000-000000000003"))
           (label "V" (at 220.98 50.8 0) (uuid "00000000-0000-4000-8000-000000000004"))"#,
    );
    for styled in [false, true] {
        for (tool, args) in [
            (
                "add_schematic_component",
                json!({"lib_id": "Test:R", "x": 228.6, "y": 76.2}),
            ),
            (
                "add_power_symbol",
                json!({"power_net": "PWR_FLAG", "lib_id": "Test:PWR_FLAG", "x": 228.6, "y": 76.2}),
            ),
            (
                "add_power_symbol",
                json!({"power_net": "PWR_FLAG", "lib_id": "Test:PWR_FLAG", "reference": "R18", "pin_number": "2"}),
            ),
        ] {
            let (dir, path) = temp_file("route_elbows_kicad10.kicad_sch", &crossing);
            let mut library = String::from("(kicad_symbol_lib (version 20251024)\n");
            for (file, name, pin) in [
                ("Device", "R", "passive"),
                ("power", "PWR_FLAG", "power_out"),
            ] {
                let stock = read_fixture(format!("reference_prefix_kicad10/{file}.kicad_sym"));
                let symbol = &stock[stock.find("(symbol ").unwrap()..];
                let symbol = symbol.trim_end().strip_suffix(')').unwrap();
                library += &if styled {
                    with_moved_pin(symbol, name, pin)
                } else {
                    symbol.to_owned()
                };
            }
            std::fs::write(dir.path().join("Test.kicad_sym"), library + ")").unwrap();
            std::fs::write(
                dir.path().join("sym-lib-table"),
                r#"(sym_lib_table (version 7) (lib (name "Test") (type "KiCad") (uri "${KIPRJMOD}/Test.kicad_sym") (options "") (descr "")))"#,
            )
            .unwrap();
            let placed = serve(&handler, tool, &path, args).await;
            assert_eq!(placed["is_error"], false, "{styled} {placed}");
            assert_eq!(placed["junctions_added"], json!([]), "{styled} {placed}");
            assert!(placed.get("merged_nets").is_none(), "{styled} {placed}");
            if placed.get("lib_id_source").is_some() {
                let args = json!({"power_net": "PWR_FLAG", "reference": "R18", "pin_number": "1"});
                let reused = serve(&handler, tool, &path, args).await;
                assert_eq!(reused["lib_id"], "Test:PWR_FLAG", "{styled} {reused}");
            }
        }
    }
}

/// KiCad 10 and 11 read an unstated style as 1 and place every style's pins
/// for style 0.
#[tokio::test]
async fn pins_follow_the_body_style_the_symbol_states() {
    let handler = handler().await;
    let sheet = with_moved_pin(&read_fixture(ELBOWS), "R", "passive");
    let at = sheet.find("(lib_id \"Device:R\")").unwrap();
    let (before, part) = sheet.split_at(at);
    for (style, expected) in [
        ("", vec!["1", "2"]),
        ("(body_style 1)", vec!["1", "2"]),
        ("(body_style 2)", vec!["1"]),
        ("(convert 2)", vec!["1"]),
        ("(body_style 0)", vec!["1", "1", "2"]),
    ] {
        let sheet = format!("{before}{}", part.replacen("(body_style 1)", style, 1));
        let (_dir, path) = temp_file("route_elbows_kicad10.kicad_sch", sheet);
        let args = json!({"reference": "R18"});
        let located = serve(&handler, "get_schematic_pin_locations", &path, args).await;
        let pins = located["pins"].as_array().unwrap().iter();
        let mut numbers: Vec<_> = pins.map(|pin| pin["number"].as_str().unwrap()).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, expected, "{style:?}: {located}");
    }
}
