//! `add_symbol_pin` (#716's follow-up) against
//! `tests/fixtures/delete_symbol_pin_source_kicad10.kicad_sym` (symbols drawn
//! for the tests, saved by KiCad) and `add_symbol_pin_added_kicad10.kicad_sym`,
//! the tool's output after three additions, which KiCad's `sym upgrade --force`
//! resaves byte for byte (see `add_symbol_pin_kicad10.README.md`). The common-body
//! duplicate case uses `symbol_pins_kicad10.kicad_sym`, documented in
//! `symbol_pins_kicad10.README.md`.

use serde_json::json;

const SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/delete_symbol_pin_source_kicad10.kicad_sym"
);
const ADDED: &str =
    include_str!("../../../copperpour-core/tests/fixtures/add_symbol_pin_added_kicad10.kicad_sym");

async fn call(arguments: serde_json::Value) -> (bool, serde_json::Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 716, "method": "tools/call",
            "params": {"name": "add_symbol_pin", "arguments": arguments}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let body = serde_json::from_str(text).unwrap_or(json!({ "text": text }));
    (is_error, body)
}

fn library(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Pins.kicad_sym");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

async fn add(
    path: &std::path::Path,
    mut arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    arguments["library_path"] = json!(path);
    call(arguments).await
}

/// Three pins: one that sorts between existing pins (number "2A" after the
/// two pins "2"), one that sorts first and is hidden with its own length and
/// direction, and one that sorts last with another style. The library is the
/// one KiCad's resave leaves unchanged: every pin as KiCad writes it, where
/// KiCad's save puts it.
#[tokio::test]
async fn pins_are_added_as_kicad_writes_and_orders_them() {
    let (_dir, path) = library(SOURCE);
    let (refused, body) = add(
        &path,
        json!({"symbol_name": "DUP", "number": "2A", "name": "EN", "type": "input", "x": -5.08, "y": -2.54}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["added"]["unit"], 1, "{body}");
    assert_eq!(body["derived_symbols"], json!([]), "{body}");

    let (refused, body) = add(
        &path,
        json!({"symbol_name": "GATE", "number": "0", "name": "", "type": "power_in", "x": 0,
               "y": 7.62, "angle": 270, "length": 3.81, "hide": true, "unit": 1, "body_style": 1}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["derived_symbols"], json!(["GATE_ALT"]), "{body}");
    assert_eq!(body["added"]["hidden"], true, "{body}");

    let (refused, body) = add(
        &path,
        json!({"symbol_name": "DUP", "number": "4", "name": "OUT", "type": "output",
               "style": "inverted", "x": 5.08, "y": -5.08, "angle": 180}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ADDED);
}

/// A pin off the 1.27 mm grid is added with a warning, as edit_symbol_pin
/// warns.
#[tokio::test]
async fn an_off_grid_pin_is_added_with_a_warning() {
    let (_dir, path) = library(SOURCE);
    let (refused, body) = add(
        &path,
        json!({"symbol_name": "DUP", "number": "5", "name": "X", "type": "passive", "x": 5.0, "y": 0}),
    )
    .await;
    assert!(!refused, "{body}");
    assert!(
        body["warnings"][0]
            .as_str()
            .is_some_and(|w| w.contains("grid")),
        "{body}"
    );
}

/// What KiCad's symbol checker would report, a unit the symbol does not draw
/// and a derived symbol are refused before writing, naming the argument.
#[tokio::test]
async fn bad_additions_are_refused_before_writing() {
    let (_dir, path) = library(SOURCE);
    let pin = |extra: serde_json::Value| {
        let mut args = json!({"name": "N", "type": "passive", "x": 0, "y": 0});
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    for (args, field, says) in [
        (
            pin(json!({"symbol_name": "DUP", "number": "3"})),
            "number",
            "duplicates",
        ),
        // Body style 2 already has a pin 1.
        (
            pin(json!({"symbol_name": "GATE", "number": "1", "body_style": 2})),
            "number",
            "duplicates",
        ),
        // Body style 0 shares every body style.
        (
            pin(json!({"symbol_name": "GATE", "number": "2", "body_style": 0, "unit": 1})),
            "number",
            "duplicates",
        ),
        // A stacked number that holds an existing one.
        (
            pin(json!({"symbol_name": "DUP", "number": "[3-5]"})),
            "number",
            "duplicates",
        ),
        (
            pin(json!({"symbol_name": "DUP", "number": "9", "unit": 2})),
            "unit",
            "draws no unit 2",
        ),
        (
            pin(json!({"symbol_name": "GATE_ALT", "number": "9"})),
            "symbol_name",
            "extends 'GATE'",
        ),
    ] {
        let (refused, body) = add(&path, args.clone()).await;
        assert!(refused, "{args}: {body}");
        assert_eq!(body["error"]["field"], field, "{args}: {body}");
        assert!(body.to_string().contains(says), "{args}: {body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE, "{args}");
    }
    // Different body styles keep one number apart, as KiCad's checker does:
    // pin 4 in body style 2 only, then pin 4 in body style 1.
    for body_style in [2, 1] {
        let (refused, body) = add(
            &path,
            pin(json!({"symbol_name": "GATE", "number": "4", "body_style": body_style})),
        )
        .await;
        assert!(!refused, "{body}");
    }
}

#[tokio::test]
async fn an_existing_common_body_pin_refuses_a_duplicate_before_writing() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/symbol_pins_kicad10.kicad_sym");
    let (_dir, path) = library(source);
    // GATE's pin 7 is in unit 2, body style 0. KiCad's CheckDuplicatePins
    // also compares it with pins in unit 1, body style 1.
    let (refused, body) = add(
        &path,
        json!({"symbol_name": "GATE", "number": "7", "unit": 1, "body_style": 1,
               "name": "N", "type": "passive", "x": 0, "y": 0}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "number", "{body}");
    assert!(body.to_string().contains("unit 2 body style 0"), "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

/// In a library older than KiCad 10's format an empty name is written `~`,
/// and before format 20241004 a hidden pin is a bare `hide`, as those KiCad
/// versions write them.
#[tokio::test]
async fn an_older_library_gets_its_own_forms() {
    let older = SOURCE.replacen("(version 20251024)", "(version 20231120)", 1);
    assert_ne!(older, SOURCE);
    let (_dir, path) = library(&older);
    let (refused, body) = add(
        &path,
        json!({"symbol_name": "DUP", "number": "6", "name": "", "type": "passive", "x": 0, "y": 5.08,
               "angle": 270, "hide": true}),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("(length 2.54) hide\n"), "{written}");
    assert!(written.contains("(name \"~\""), "{written}");
}

/// Values the schema refuses are refused by the handler's own parsing too.
#[test]
fn the_parser_refuses_what_the_schema_refuses() {
    let base = json!({"number": "1", "name": "A", "type": "passive", "x": 0, "y": 0});
    for (key, value) in [
        ("angle", json!(45)),
        ("type", json!("not_connected")),
        ("style", json!("bubble")),
        ("length", json!(-1)),
        ("hide", json!("yes")),
        ("name", json!(null)),
        ("number", json!("")),
    ] {
        let mut args = base.clone();
        args[key] = value.clone();
        let error = super::parse_new_pin(&args).expect_err("refused");
        let text = serde_json::to_string(&error).unwrap();
        assert!(text.contains(key), "{key}={value}: {text}");
    }
    for missing in ["type", "x", "y"] {
        let mut args = base.clone();
        args.as_object_mut().unwrap().remove(missing);
        assert!(super::parse_new_pin(&args).is_err(), "{missing}");
    }
}

/// The readback names a library that does not hold the asked pin.
#[test]
fn the_readback_refuses_a_library_without_the_pin() {
    let pin = super::parse_new_pin(
        &json!({"number": "2A", "name": "EN", "type": "input", "x": -5.08, "y": -2.54}),
    )
    .unwrap();
    assert!(super::add_readback_mismatch(SOURCE, SOURCE, "DUP", &pin).is_some());
    // One pin added, as the tool writes it, but with another name: only the
    // check of the added pin's content can see it.
    let (written, _) =
        super::prepare_add(std::path::Path::new("Pins.kicad_sym"), SOURCE, "DUP", &pin).unwrap();
    assert_eq!(
        super::add_readback_mismatch(&written, SOURCE, "DUP", &pin),
        None
    );
    let wrong = written.replacen("(name \"EN\"", "(name \"EX\"", 1);
    assert!(super::add_readback_mismatch(&wrong, SOURCE, "DUP", &pin).is_some());
}

/// KiCad sorts pin numbers as numbers (`StrNumCmp`: 10 after 3), and where it
/// reads two numbers as equal (`01` and `1`), by x, then by y pointing down.
/// Each order was checked against KiCad's resave of the result.
#[tokio::test]
async fn pins_sort_by_number_then_x_then_y_as_kicad_sorts_them() {
    for (number, x, y, order) in [
        ("10", 0.0, 5.08, ["1", "2", "2", "3", "10"]),
        ("01", -10.0, 0.0, ["01", "1", "2", "2", "3"]),
        // Same number and x as pin 1 at y 0; up in the file is down-negative.
        ("01", -5.08, 2.54, ["01", "1", "2", "2", "3"]),
    ] {
        let (_dir, path) = library(SOURCE);
        let (refused, body) = add(
            &path,
            json!({"symbol_name": "DUP", "number": number, "name": "Z", "type": "passive", "x": x, "y": y}),
        )
        .await;
        assert!(!refused, "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        let unit = &written[written.find("(symbol \"DUP_1_1\"").unwrap()
            ..written.find("(symbol \"GATE\"").unwrap()];
        let numbers: Vec<&str> = unit
            .match_indices("(number \"")
            .map(|(at, head)| {
                let rest = &unit[at + head.len()..];
                &rest[..rest.find('"').unwrap()]
            })
            .collect();
        assert_eq!(numbers, order, "{number} at ({x}, {y})");
    }
}

/// A new pin takes the name and number size of the symbol's first pin, so it
/// looks like the others.
#[tokio::test]
async fn a_new_pin_takes_the_text_size_of_the_symbols_pins() {
    let start = SOURCE.find("(symbol \"DUP_1_1\"").unwrap();
    let small = format!(
        "{}{}",
        &SOURCE[..start],
        SOURCE[start..].replacen("(size 1.27 1.27)", "(size 1 1)", 1).replacen(
            "(number \"1\"\n\t\t\t\t\t(effects\n\t\t\t\t\t\t(font\n\t\t\t\t\t\t\t(size 1.27 1.27)",
            "(number \"1\"\n\t\t\t\t\t(effects\n\t\t\t\t\t\t(font\n\t\t\t\t\t\t\t(size 0.8 0.8)",
            1
        )
    );
    let (_dir, path) = library(&small);
    let (refused, body) = add(
        &path,
        json!({"symbol_name": "DUP", "number": "9", "name": "N", "type": "passive", "x": 0, "y": 7.62}),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    let pin = &written[written.find("(number \"9\"").unwrap() - 120..];
    assert!(
        pin.contains(
            "(name \"N\"\n\t\t\t\t\t(effects\n\t\t\t\t\t\t(font\n\t\t\t\t\t\t\t(size 1 1)"
        ),
        "{pin}"
    );
    assert!(
        pin.contains(
            "(number \"9\"\n\t\t\t\t\t(effects\n\t\t\t\t\t\t(font\n\t\t\t\t\t\t\t(size 0.8 0.8)"
        ),
        "{pin}"
    );
}
