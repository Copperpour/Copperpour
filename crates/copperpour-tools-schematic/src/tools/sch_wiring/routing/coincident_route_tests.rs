use crate::mcp::handler::McpHandler;
use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_sexp::{parser::parse_sexp, schematic::extract_wires};
use serde_json::json;
use std::path::PathBuf;

const SHEET: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch"
);

async fn setup(source: &str) -> (McpHandler, tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(&path, source).unwrap();
    (handler().await, dir, path)
}

fn assert_connect_complete_at(result: serde_json::Value, path: &std::path::Path, x: f64, y: f64) {
    assert_eq!(
        result,
        json!({
            "is_error": false, "already_connected": true, "x": x, "y": y,
            "outcome": {
                "status": "complete", "target": path.display().to_string(),
                "source": "saved_file",
                "requested": 1, "completed": 1, "failed": 0, "retry": null
            }
        }),
    );
}

fn assert_blocked(result: &serde_json::Value, operation: &str, reason: &str) {
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
    assert_eq!(result["error"]["operation"], operation, "{result}");
    assert_eq!(result["error"]["reasons"], json!([reason]), "{result}");
}

async fn batch_legacy_contact(handler: &McpHandler, path: &std::path::Path, touches: bool) {
    let before = std::fs::read(path).unwrap();
    let result = serve(
        handler,
        "batch_connect_pins",
        path,
        json!({"connections": [{"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}]}),
    )
    .await;
    let expected = if touches {
        json!({"is_error": false, "connected_count": 0, "errors": [],
               "already_connected": [{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]})
    } else {
        // #1459: an all-fail batch is a typed `plan_blocked` refusal
        // carrying the per-pair reasons, not a kindless `isError`.
        json!({"is_error": true, "connected_count": 0, "already_connected": [],
               "errors": ["J1.1 -> R1.1: KiCad would read a wire end away from its requested pin"],
               "message": "batch_connect_pins connected no pin",
               "error": {"kind": "plan_blocked", "operation": "batch_connect_pins",
                         "reasons": ["J1.1 -> R1.1: KiCad would read a wire end away from its requested pin"]}})
    };
    assert_eq!(result, expected);
    assert!(
        std::fs::read(path).unwrap() == before,
        "batch changed sheet"
    );
}

#[tokio::test]
async fn connect_pins_reports_coincident_tips_without_writing() {
    // KiCad rounds the resistor origin and its local pin coordinate separately.
    // These both move by less than one half-unit, but their sum would move the
    // written wire by a full unit if only route_between checked its length.
    let source = SHEET
        .replacen("(at 59.69 50.8 90)", "(at 59.689951 50.8 90)", 1)
        .replacen("(at 0 3.81 270)", "(at 0 3.810049 270)", 1);
    let (handler, _dir, path) = setup(&source).await;
    let result = serve(
        &handler,
        "connect_pins",
        &path,
        json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == source.as_bytes(),
        "sheet changed"
    );
    assert_connect_complete_at(result, &path, 55.88, 50.8);
    batch_legacy_contact(&handler, &path, true).await;
}

#[tokio::test]
async fn connect_pins_reports_tips_that_touch_after_kicad_truncates_the_angle() {
    let source = SHEET.replacen("(at 59.69 50.8 90)", "(at 59.69 50.8 90.5)", 1);
    let (handler, _dir, path) = setup(&source).await;
    let result = serve(
        &handler,
        "connect_pins",
        &path,
        json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == source.as_bytes(),
        "sheet changed"
    );
    assert_connect_complete_at(result, &path, 55.88, 50.8);
    batch_legacy_contact(&handler, &path, true).await;
}

#[tokio::test]
async fn named_pin_routes_check_sheet_angles_before_reporting_hidden_contact() {
    let source = HIDDEN.replacen("(at 59.69 76.2 90)", "(at 59.69 76.2 45)", 1);
    assert_ne!(source, HIDDEN);
    let (handler, _dir, path) = setup(&source).await;
    let pair = json!({"ref1": "#PWR01", "pin1": "1", "ref2": "R30", "pin2": "1"});
    let reason = "R3 has a saved symbol angle KiCad cannot load";
    let single = serve(&handler, "connect_pins", &path, pair.clone()).await;
    assert_blocked(&single, "connect_pins", reason);
    assert!(single.get("already_connected").is_none(), "{single}");
    let batch = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [pair]}),
    )
    .await;
    assert_eq!(
        batch,
        json!({"is_error": true, "connected_count": 0, "already_connected": [],
               "errors": [format!("#PWR01.1 -> R30.1: {reason}")],
               "message": "batch_connect_pins connected no pin",
               "error": {"kind": "plan_blocked", "operation": "batch_connect_pins",
                         "reasons": [format!("#PWR01.1 -> R30.1: {reason}")]}})
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

fn repeated_position_route_args(tool: &str) -> serde_json::Value {
    let pair = json!({"ref1": "R20", "pin1": "2", "ref2": "R21", "pin2": "2"});
    if tool == "connect_pins" {
        pair
    } else {
        json!({"connections": [pair]})
    }
}

async fn check_repeated_symbol_position(tool: &str, positions: &str) {
    let token = "\n\t\t(at 59.69 50.8 90)";
    assert_eq!(SHEET.matches(token).count(), 1);
    let reason = "R1 has more than one saved position record";
    let input = SHEET.replacen(token, positions, 1);
    let (handler, _dir, path) = setup(&input).await;
    let result = serve(&handler, tool, &path, repeated_position_route_args(tool)).await;
    if tool == "connect_pins" {
        assert_blocked(&result, tool, reason);
    } else {
        assert_eq!(
            result,
            json!({"is_error": true, "connected_count": 0, "already_connected": [],
                   "errors": [format!("R20.2 -> R21.2: {reason}")],
                   "message": "batch_connect_pins connected no pin",
                   "error": {"kind": "plan_blocked", "operation": "batch_connect_pins",
                             "reasons": [format!("R20.2 -> R21.2: {reason}")]}}),
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), input);
}

const MALFORMED_SECOND: &str = "\n\t\t(at 59.69 50.8 90)\n\t\t(at 124.46 140.97 wrong)";
const VALID_SECOND: &str = "\n\t\t(at 59.69 50.8 90)\n\t\t(at 124.46 140.97 0)";

#[tokio::test]
async fn connect_pins_refuses_a_malformed_second_symbol_position() {
    check_repeated_symbol_position("connect_pins", MALFORMED_SECOND).await;
}

#[tokio::test]
async fn batch_connect_pins_refuses_a_malformed_second_symbol_position() {
    check_repeated_symbol_position("batch_connect_pins", MALFORMED_SECOND).await;
}

#[tokio::test]
async fn connect_pins_refuses_a_valid_second_symbol_position() {
    check_repeated_symbol_position("connect_pins", VALID_SECOND).await;
}

#[tokio::test]
async fn batch_connect_pins_refuses_a_valid_second_symbol_position() {
    check_repeated_symbol_position("batch_connect_pins", VALID_SECOND).await;
}

#[tokio::test]
async fn named_pin_routes_name_the_repeated_position_with_unreadable_coordinates() {
    for tool in ["connect_pins", "batch_connect_pins"] {
        check_repeated_symbol_position(tool, "\n\t\t(at wrong 50.8 90)\n\t\t(at 124.46 140.97 0)")
            .await;
    }
}

#[tokio::test]
async fn named_pin_routes_draw_on_a_single_position_sheet() {
    for tool in ["connect_pins", "batch_connect_pins"] {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(&handler, tool, &path, repeated_position_route_args(tool)).await;
        assert_eq!(result["is_error"], false, "{tool}: {result}");
        assert_added_wire(&path, (63.5, 143.51), (81.28, 143.51));
    }
}

const MISSED_NET_ANCHOR: &str =
    "R1.2: KiCad would read the wire or label anchor away from the pin tip";

fn fractional_net_anchor_sheet(angle: &str) -> String {
    let position = "\n\t\t(at 59.69 50.8 90)";
    assert_eq!(SHEET.matches(position).count(), 1);
    SHEET.replacen(position, &format!("\n\t\t(at 59.69 50.8 {angle})"), 1)
}

#[tokio::test]
async fn connect_to_net_refuses_a_missed_net_anchor() {
    let source = fractional_net_anchor_sheet("90.5");
    let (handler, _dir, path) = setup(&source).await;
    let tool = "connect_to_net";
    let args = json!({"reference": "R1", "pin_number": "2", "net": "PROBE"});
    let result = serve(&handler, tool, &path, args.clone()).await;
    assert_blocked(&result, tool, MISSED_NET_ANCHOR);
    assert_eq!(
        result["message"],
        format!("connect_to_net did not place a label: {MISSED_NET_ANCHOR}"),
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(&handler, tool, &path, args).await;
    assert_eq!(result["connected"], "PROBE", "{result}");
    assert_added_wire(&path, (63.5, 50.8), (66.04, 50.8));
}

#[tokio::test]
async fn batch_connect_to_net_refuses_a_missed_net_anchor() {
    let source = fractional_net_anchor_sheet("90.5");
    let (handler, _dir, path) = setup(&source).await;
    let tool = "batch_connect_to_net";
    let args = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE"});
    let result = serve(&handler, tool, &path, args).await;
    assert_blocked(&result, tool, MISSED_NET_ANCHOR);
    assert_eq!(
        result["message"],
        json!("batch_connect_to_net did not place a label"),
        "{result}"
    );
    assert_eq!(result["added_count"], 0, "{result}");
    assert_eq!(result["errors"], json!([MISSED_NET_ANCHOR]), "{result}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn batch_connect_to_net_keeps_good_stubs_next_to_a_missed_net_anchor() {
    let source = fractional_net_anchor_sheet("90.5");
    let (handler, _dir, path) = setup(&source).await;
    let result = serve(
        &handler,
        "batch_connect_to_net",
        &path,
        json!({"pins": [{"reference": "R1", "pin_number": "2"},
                        {"reference": "R20", "pin_number": "2"}],
               "net": "PROBE", "direction": "right", "stub_length": 2.54}),
    )
    .await;
    assert_eq!(result["is_error"], false, "{result}");
    assert!(result.get("error").is_none(), "{result}");
    assert_eq!(result["added_count"], 1, "{result}");
    assert_eq!(result["errors"], json!([MISSED_NET_ANCHOR]), "{result}");
    assert_eq!(result["added"][0]["reference"], "R20", "{result}");
    assert_added_wire(&path, (63.5, 143.51), (66.04, 143.51));
    let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let anchors: Vec<_> = copperpour_sexp::schematic::extract_labels(&tree)
        .into_iter()
        .filter(|label| label.net == "PROBE")
        .map(|label| (label.x, label.y))
        .collect();
    assert_eq!(anchors, [(66.04, 143.51)]);
}

#[tokio::test]
async fn a_missed_net_anchor_does_not_allow_a_join_to_its_wire() {
    // R1.2 is at (63.5, 50.8) in KiCad. The raw fractional tip falls
    // just above it, on the wire leading to OTHER.
    let (handler, _dir, path) = setup(&fractional_net_anchor_sheet("90.05")).await;
    for (tool, args) in [
        (
            "move_schematic_component",
            json!({"reference": "R20", "x": 67.31, "y": 46.99}),
        ),
        (
            "add_wire",
            json!({"x1": 63.5, "y1": 50.8, "x2": 63.5, "y2": 48.26}),
        ),
        (
            "add_schematic_net_label",
            json!({"net": "OTHER", "x": 63.5, "y": 48.26}),
        ),
    ] {
        let result = serve(&handler, tool, &path, args).await;
        assert_eq!(result["is_error"], false, "{tool}: {result}");
    }
    let before = std::fs::read(&path).unwrap();
    let result = serve(
        &handler,
        "batch_connect_to_net",
        &path,
        json!({"pins": [{"reference": "R1", "pin_number": "2"},
                        {"reference": "R20", "pin_number": "2"}],
               "net": "PROBE", "direction": "left", "stub_length": 3.81}),
    )
    .await;
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(result["added_count"], 0, "{result}");
    assert_eq!(
        result["errors"],
        json!([
            MISSED_NET_ANCHOR,
            "R20.2: the left stub would join R1 pin 2 at (63.5, 50.8) on net OTHER, label OTHER at (63.5, 48.26) on net OTHER"
        ]),
        "{result}"
    );
    // #1417: mixed blocked-anchor and stub failures carry one typed
    // refusal whose reasons are every pin's reason, not anchors only.
    assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
    assert_eq!(
        result["error"]["operation"], "batch_connect_to_net",
        "{result}"
    );
    assert_eq!(result["error"]["reasons"], result["errors"], "{result}");
    assert_eq!(
        result["message"],
        json!("batch_connect_to_net did not place a label"),
        "{result}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn retry_places_a_label_when_the_legacy_label_misses_the_pin() {
    let (handler, _dir, path) = setup(SHEET).await;
    // Keep the old label at the 90.05-degree tip, but the symbol is now at 90.
    let result = serve(
        &handler,
        "connect_to_net",
        &path,
        json!({"pin_x": 63.499999, "pin_y": 50.796675, "net": "PROBE", "stub_length": 0}),
    )
    .await;
    assert_eq!(result["is_error"], false, "{result}");
    let request = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE"});
    let result = serve(&handler, "batch_connect_to_net", &path, request.clone()).await;
    assert_eq!(result["is_error"], false, "{result}");
    assert!(result["added"][0].get("deduplicated").is_none(), "{result}");
    let saved = std::fs::read_to_string(&path).unwrap();
    let mut anchors: Vec<_> =
        copperpour_sexp::schematic::extract_labels(&parse_sexp(&saved).unwrap())
            .into_iter()
            .filter(|label| label.net == "PROBE")
            .map(|label| (label.x, label.y))
            .collect();
    anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(anchors, [(63.499999, 50.796675), (63.5, 50.8)]);

    let result = serve(&handler, "batch_connect_to_net", &path, request).await;
    assert_eq!(result["added"][0]["deduplicated"], true, "{result}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

#[tokio::test]
async fn retry_places_a_wire_when_the_legacy_stub_misses_the_pin() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "connect_to_net",
        &path,
        json!({"pin_x": 63.499999, "pin_y": 50.796675, "net": "PROBE",
               "direction": "right", "stub_length": 2.54}),
    )
    .await;
    assert_eq!(result["is_error"], false, "{result}");
    let before = extract_wires(&parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap());
    let args = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE",
                      "direction": "right", "stub_length": 2.54});
    let result = serve(&handler, "batch_connect_to_net", &path, args.clone()).await;
    assert_eq!(result["is_error"], false, "{result}");
    let saved = std::fs::read_to_string(&path).unwrap();
    let after = extract_wires(&parse_sexp(&saved).unwrap());
    let new: Vec<_> = after
        .iter()
        .filter(|wire| !before.iter().any(|old| old.uuid == wire.uuid))
        .map(|wire| ((wire.x1, wire.y1), (wire.x2, wire.y2)))
        .collect();
    assert_eq!(new, [((63.5, 50.8), (66.04, 50.8))], "{result}");

    let result = serve(&handler, "batch_connect_to_net", &path, args).await;
    assert_eq!(result["added"][0]["deduplicated"], true, "{result}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

#[tokio::test]
async fn connect_pins_refuses_a_nonzero_wire_that_would_miss_a_pin() {
    let source = SHEET
        .replacen("(at 59.69 50.8 90)", "(at 59.690151 50.8 90)", 1)
        .replacen("(at 0 3.81 270)", "(at 0 3.810049 270)", 1);
    // KiCad puts R1.1 at 55.8802; the raw wire would end at 55.8801.
    let (handler, _dir, path) = setup(&source).await;
    let result = serve(
        &handler,
        "connect_pins",
        &path,
        json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == source.as_bytes(),
        "sheet changed"
    );
    assert_blocked(
        &result,
        "connect_pins",
        "KiCad would read a wire end away from its requested pin",
    );
    batch_legacy_contact(&handler, &path, false).await;
}

#[tokio::test]
async fn connect_pins_refuses_a_pin_from_an_inactive_body_style() {
    let source = SHEET.replacen(
        "(symbol \"R_1_1\"",
        "(symbol \"R_1_2\"\n\
         (pin passive line (at 0 -3.81 90) (length 1.27)\n\
         (name \"\" (effects (font (size 1.27 1.27))))\n\
         (number \"99\" (effects (font (size 1.27 1.27))))))\n\
         (symbol \"R_1_1\"",
        1,
    );
    assert_ne!(source, SHEET);
    let (handler, _dir, path) = setup(&source).await;
    let pair = json!({"ref1": "R20", "pin1": "99", "ref2": "R21", "pin2": "2"});
    let result = serve(&handler, "connect_pins", &path, pair.clone()).await;
    assert!(
        std::fs::read(&path).unwrap() == source.as_bytes(),
        "sheet changed"
    );
    assert_blocked(
        &result,
        "connect_pins",
        "the requested pin position is not verified in its placed body style",
    );
    let batch = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [pair]}),
    )
    .await;
    assert_eq!(
        batch,
        json!({
            "is_error": true,
            "connected_count": 0,
            "already_connected": [],
            "errors": [
                "R20.99 -> R21.2: the requested pin position is not verified in its placed body style"
            ],
            "message": "batch_connect_pins connected no pin",
            "error": {
                "kind": "plan_blocked",
                "operation": "batch_connect_pins",
                "reasons": [
                    "R20.99 -> R21.2: the requested pin position is not verified in its placed body style"
                ]
            }
        })
    );
    assert_eq!(std::fs::read(&path).unwrap(), source.as_bytes());
}

const HIDDEN: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/hidden_pin_contact_kicad10.kicad_sch"
);
const VISIBLE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/visible_pin_contact_kicad10.kicad_sch"
);
const ALTERNATE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/alternate_pin_contact_kicad10.kicad_sch"
);
const UNPROVEN_CONTACT: &str = "the pin tips coincide, but contact cannot be confirmed \
                                for an electrically unconnected or unresolved pin";

async fn assert_contact(source: &str, from: &str, to: &str, x: f64, y: f64) {
    let (handler, _dir, path) = setup(source).await;
    assert_contact_at(&handler, &path, source, from, to, (x, y)).await;
}

async fn assert_contact_at(
    handler: &McpHandler,
    path: &std::path::Path,
    source: &str,
    from: &str,
    to: &str,
    (x, y): (f64, f64),
) {
    let pair = json!({"ref1": from, "pin1": "1", "ref2": to, "pin2": "1"});
    let single = serve(handler, "connect_pins", path, pair.clone()).await;
    assert_connect_complete_at(single, path, x, y);
    assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());

    let batch = serve(
        handler,
        "batch_connect_pins",
        path,
        json!({"connections": [pair]}),
    )
    .await;
    assert_eq!(
        batch,
        json!({
            "is_error": false,
            "connected_count": 0,
            "already_connected": [{"pair": format!("{from}.1 -> {to}.1"), "x": x, "y": y}],
            "errors": []
        })
    );
    assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());
}

#[tokio::test]
async fn reports_hidden_power_pin_contact_without_writing() {
    assert_contact(HIDDEN, "#PWR01", "R30", 124.46, 137.16).await;
}

#[tokio::test]
async fn reports_visible_power_pin_contact_without_writing() {
    assert_contact(VISIBLE, "#PWR01", "R30", 124.46, 137.16).await;
}

#[tokio::test]
async fn reports_hidden_passive_pin_contact_without_writing() {
    assert_contact(HIDDEN, "R2", "R1", 55.88, 50.8).await;
}

async fn assert_contact_refusal(source: &str, a: (&str, &str), b: (&str, &str)) {
    let (handler, _dir, path) = setup(source).await;
    assert_contact_refusal_at(&handler, &path, source, a, b).await;
}

async fn assert_contact_refusal_at(
    handler: &McpHandler,
    path: &std::path::Path,
    source: &str,
    a: (&str, &str),
    b: (&str, &str),
) {
    for ((from, pin1), (to, pin2)) in [(a, b), (b, a)] {
        let pair = json!({"ref1": from, "pin1": pin1, "ref2": to, "pin2": pin2});
        let single = serve(handler, "connect_pins", path, pair.clone()).await;
        assert_blocked(&single, "connect_pins", UNPROVEN_CONTACT);
        assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());

        let batch = serve(
            handler,
            "batch_connect_pins",
            path,
            json!({"connections": [pair]}),
        )
        .await;
        assert_eq!(
            batch,
            json!({
                "is_error": true,
                "connected_count": 0,
                "already_connected": [],
                "errors": [format!("{from}.{pin1} -> {to}.{pin2}: {UNPROVEN_CONTACT}")],
                "message": "batch_connect_pins connected no pin",
                "error": {
                    "kind": "plan_blocked",
                    "operation": "batch_connect_pins",
                    "reasons": [format!("{from}.{pin1} -> {to}.{pin2}: {UNPROVEN_CONTACT}")]
                }
            })
        );
        assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());
    }
}

#[tokio::test]
async fn refuses_contact_with_a_no_connect_pin() {
    assert_contact_refusal(HIDDEN, ("R3", "1"), ("R4", "1")).await;
}

#[tokio::test]
async fn refuses_contact_with_an_unconnected_pin() {
    // Keep the existing fail-closed check for this noncanonical type.
    let source = HIDDEN.replacen("(pin no_connect line", "(pin unconnected line", 1);
    assert_contact_refusal(&source, ("R3", "1"), ("R4", "1")).await;
}

#[tokio::test]
async fn refuses_contact_with_a_selected_no_connect_alternate() {
    assert_contact_refusal(ALTERNATE, ("U1", "16"), ("R1", "1")).await;
}

#[tokio::test]
async fn refuses_contact_with_a_selected_legacy_unconnected_alternate() {
    // KiCad normalizes the old spelling when resaving this definition.
    let source = ALTERNATE.replacen(
        "(alternate \"NC\" no_connect line)",
        "(alternate \"NC\" unconnected line)",
        1,
    );
    assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
}

#[tokio::test]
async fn refuses_contact_for_an_unresolved_pin_number() {
    let (handler, _dir, path) = setup(HIDDEN).await;
    let pair = json!({"ref1": "#PWR01", "pin1": "1", "ref2": "R30", "pin2": "99"});
    let single = serve(&handler, "connect_pins", &path, pair.clone()).await;
    assert_eq!(single["is_error"], true, "{single}");
    assert_eq!(
        single["error"],
        json!({
            "kind": "stale_target",
            "target": "R30 pin 99",
            "reason": "R30 has no pin 99 on placed unit 1",
        }),
    );
    assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
    let batch = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [pair]}),
    )
    .await;
    assert_eq!(
        batch,
        json!({
            "is_error": true,
            "connected_count": 0,
            "already_connected": [],
            "errors": ["R30 pin 99: R30 has no pin 99 on placed unit 1"],
            "message": "batch_connect_pins connected no pin",
            "error": {
                "kind": "plan_blocked",
                "operation": "batch_connect_pins",
                "reasons": ["R30 pin 99: R30 has no pin 99 on placed unit 1"]
            }
        })
    );
    assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
}

#[tokio::test]
async fn refuses_contact_when_the_placement_has_two_positions() {
    let source = HIDDEN.replacen(
        "(at 124.46 137.16 0)",
        "(at 124.46 137.16 0)\n\t\t(at 127 137.16 0)",
        1,
    );
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_the_library_pin_has_two_positions() {
    let source = HIDDEN.replacen("(at 0 0 270)", "(at 0 0 270)\n\t\t\t\t\t(at 2.54 0 270)", 1);
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_placed_symbol_has_an_invalid_orientation() {
    // KiCad cannot save a symbol with this angle. Only change the target's
    // angle in a copy of its saved fixture; GND still has a zero pin offset.
    let source = HIDDEN.replacen("(at 124.46 137.16 0)", "(at 124.46 137.16 45)", 1);
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_saved_orientation_is_not_numeric() {
    for replacement in ["(at 124.46 137.16)", "(at 124.46 137.16 bogus)"] {
        let source = HIDDEN.replacen("(at 124.46 137.16 0)", replacement, 1);
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }
}

async fn setup_reused_contact(
    swap_resistor_references: bool,
) -> (McpHandler, tempfile::TempDir, PathBuf, String) {
    let root = "11111111-1111-4111-8111-111111111111";
    let source = VISIBLE
        .replace(
            "(project \"visible_pin_contact_kicad10\"",
            "(project \"reuse\"",
        )
        .replacen(
            "(uuid \"4be0b2af-bd2b-4f96-9495-a33ac608abb9\")",
            "(uuid \"44444444-4444-4444-8444-444444444444\")",
            1,
        );
    let source = [("#PWR01", "#PWR02"), ("R30", "R31")].into_iter().fold(
        source,
        |source, (first, second)| {
            let fields = |reference| {
                format!("\n\t\t\t\t\t(reference \"{reference}\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)")
            };
            let path = |sheet, reference| {
                format!("\t\t\t\t(path \"/{root}/{sheet}\"{}", fields(reference))
            };
            let (on_a, on_b) = if swap_resistor_references && first == "R30" {
                (second, first)
            } else {
                (first, second)
            };
            let changed = source.replacen(
                &format!(
                    "\t\t\t\t(path \"/4be0b2af-bd2b-4f96-9495-a33ac608abb9\"{}",
                    fields(first)
                ),
                &format!(
                    "{}\n{}",
                    path("22222222-2222-4222-8222-222222222222", on_a),
                    path("33333333-3333-4333-8333-333333333333", on_b)
                ),
                1,
            );
            assert_ne!(changed, source);
            changed
        },
    );
    let (handler, dir, path) = setup(&source).await;
    let sheets = [
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
    ]
    .map(|uuid| {
        format!(
            "(sheet (at 50.8 50.8) (size 25.4 12.7) (uuid \"{uuid}\") \
                 (property \"Sheetfile\" \"pin_contact.kicad_sch\" (at 50.8 50.8 0)))"
        )
    });
    std::fs::write(dir.path().join("reuse.kicad_pro"), "{}").unwrap();
    std::fs::write(
        dir.path().join("reuse.kicad_sch"),
        format!(
            "(kicad_sch (version 20260306) (uuid \"{root}\") (lib_symbols) {} {})",
            sheets[0], sheets[1]
        ),
    )
    .unwrap();
    (handler, dir, path, source)
}

#[tokio::test]
async fn reports_contact_on_a_reused_sheet_with_different_references() {
    let (handler, _dir, path, source) = setup_reused_contact(false).await;
    assert_contact_at(&handler, &path, &source, "#PWR01", "R30", (124.46, 137.16)).await;
}

#[tokio::test]
async fn refuses_contact_when_references_only_match_on_different_sheet_paths() {
    let (handler, _dir, path, source) = setup_reused_contact(true).await;
    assert_contact_refusal_at(&handler, &path, &source, ("#PWR01", "1"), ("R30", "1")).await;
}

fn with_foreign_reference(value: &str, unit: u32) -> String {
    let source = VISIBLE.replacen(
        "(reference \"R30\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)",
        &format!(
            "(reference \"R30\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)\n\
             \t\t\t(project \"another_project\"\n\
             \t\t\t\t(path \"/dab0b233-ece6-4f85-a589-8d8164617309\"\n\
             \t\t\t\t\t{value}\n\t\t\t\t\t(unit {unit})\n\t\t\t\t)\n\t\t\t)"
        ),
        1,
    );
    assert_ne!(source, VISIBLE);
    source
}

#[tokio::test]
async fn reports_contact_with_a_different_reference_in_another_project() {
    let source = with_foreign_reference("(reference \"R99\")", 1);
    assert_contact(&source, "#PWR01", "R30", 124.46, 137.16).await;
}

#[tokio::test]
async fn refuses_contact_when_only_another_project_matches_the_reference() {
    let source = with_foreign_reference("(reference \"R30\")", 1).replacen(
        "(reference \"R30\")",
        "(reference \"R99\")",
        1,
    );
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_a_saved_path_has_conflicting_references() {
    let source = with_foreign_reference("(reference \"R99\")", 1).replacen(
        "/dab0b233-ece6-4f85-a589-8d8164617309",
        "/4be0b2af-bd2b-4f96-9495-a33ac608abb9",
        1,
    );
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_a_path_alias_hides_a_conflicting_reference() {
    for alias in [
        "//4be0b2af-bd2b-4f96-9495-a33ac608abb9",
        "/4BE0B2AF-BD2B-4F96-9495-A33AC608ABB9",
    ] {
        let source = with_foreign_reference("(reference \"R99\")", 1).replacen(
            "/dab0b233-ece6-4f85-a589-8d8164617309",
            alias,
            1,
        );
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }
}

#[tokio::test]
async fn refuses_contact_when_saved_instance_unit_disagrees() {
    let source = with_foreign_reference("(reference \"R99\")", 2);
    assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_no_saved_instance_reference_matches() {
    let source = HIDDEN.replacen("(reference \"R1\")", "(reference \"R99\")", 1);
    assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_a_saved_instance_repeats_identity_fields() {
    for replacement in [
        "(reference \"R1\") (reference \"R99\")\n\t\t\t\t\t(unit 1)",
        "(reference \"R1\")\n\t\t\t\t\t(unit 1) (unit 2)",
    ] {
        let source = HIDDEN.replacen("(reference \"R1\")\n\t\t\t\t\t(unit 1)", replacement, 1);
        assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
    }
}

#[tokio::test]
async fn refuses_contact_when_a_saved_instance_omits_an_identity_field() {
    for replacement in ["(reference \"R1\")", "(unit 1)"] {
        let source = HIDDEN.replacen("(reference \"R1\")\n\t\t\t\t\t(unit 1)", replacement, 1);
        assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
    }
}

#[tokio::test]
async fn refuses_contact_when_a_saved_instance_has_no_reference_value() {
    for replacement in ["(reference)", "(reference \"\")"] {
        let source = with_foreign_reference(replacement, 1);
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }
}

#[tokio::test]
async fn refuses_contact_when_selected_alternate_has_two_definitions() {
    let source = ALTERNATE.replacen(
        "(alternate \"NC\" no_connect line)",
        "(alternate \"NC\" input line)\n\t\t\t\t\t(alternate \"NC\" no_connect line)",
        1,
    );
    assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_a_placed_pin_repeats_its_alternate_selection() {
    let source = ALTERNATE.replacen(
        "(alternate \"NC\")",
        "(alternate \"VPP\") (alternate \"NC\")",
        1,
    );
    assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
}

#[tokio::test]
async fn refuses_contact_when_a_placed_pin_has_no_alternate_name() {
    let source = ALTERNATE.replacen("(alternate \"NC\")", "(alternate)", 1);
    assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
}

#[tokio::test]
async fn keeps_hidden_contact_when_another_touching_pair_is_refused() {
    let (handler, _dir, path) = setup(HIDDEN).await;
    let result = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "R1", "pin1": "1", "ref2": "R2", "pin2": "1"},
            {"ref1": "R3", "pin1": "1", "ref2": "R4", "pin2": "1"}
        ]}),
    )
    .await;
    assert_eq!(
        result,
        json!({
            "is_error": false,
            "connected_count": 0,
            "already_connected": [{"pair": "R1.1 -> R2.1", "x": 55.88, "y": 50.8}],
            "errors": [format!("R3.1 -> R4.1: {UNPROVEN_CONTACT}")]
        })
    );
    assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
}

#[tokio::test]
async fn coordinate_route_refuses_endpoints_that_kicad_reads_as_one_point() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "add_schematic_connection",
        &path,
        json!({"x1": 40.0, "y1": 25.0, "x2": 40.000049, "y2": 25.000049}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == SHEET.as_bytes(),
        "sheet changed"
    );
    assert_blocked(
        &result,
        "add_schematic_connection",
        "KiCad would read a zero-length wire segment",
    );
}

#[tokio::test]
async fn coordinate_route_refuses_a_bend_with_a_collapsed_leg() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "add_schematic_connection",
        &path,
        json!({"x1": 160000.0, "y1": 25.0, "x2": 160001.0, "y2": 26.0}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == SHEET.as_bytes(),
        "sheet changed"
    );
    assert_blocked(
        &result,
        "add_schematic_connection",
        "KiCad would read a zero-length wire segment",
    );
}

#[tokio::test]
async fn coordinate_route_draws_a_short_nonzero_wire() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "add_schematic_connection",
        &path,
        json!({"x1": 40.0, "y1": 25.0, "x2": 40.000051, "y2": 25.0}),
    )
    .await;
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["path"], json!([[40.0, 25.0], [40.000051, 25.0]]));
    assert_added_wire(&path, (40.0, 25.0), (40.000051, 25.0));
}

fn assert_added_wire(path: &std::path::Path, from: (f64, f64), to: (f64, f64)) {
    let before = extract_wires(&parse_sexp(SHEET).unwrap());
    let after = std::fs::read_to_string(path).unwrap();
    let wires = extract_wires(&parse_sexp(&after).unwrap());
    assert_eq!(wires.len(), before.len() + 1);
    let added = wires
        .iter()
        .find(|wire| !before.iter().any(|old| old.uuid == wire.uuid))
        .unwrap();
    assert_eq!(((added.x1, added.y1), (added.x2, added.y2)), (from, to));
}

#[tokio::test]
async fn batch_connect_pins_reports_coincident_pairs_without_writing() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}
        ]}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == SHEET.as_bytes(),
        "sheet changed"
    );
    assert_eq!(
        result,
        json!({
            "is_error": false,
            "connected_count": 0,
            "already_connected": [{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}],
            "errors": []
        })
    );
}

#[tokio::test]
async fn batch_connect_pins_keeps_contact_success_when_another_pair_fails() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"},
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "99"}
        ]}),
    )
    .await;
    assert!(
        std::fs::read(&path).unwrap() == SHEET.as_bytes(),
        "sheet changed"
    );
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["connected_count"], 0, "{result}");
    assert_eq!(
        result["already_connected"],
        json!([{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]),
        "{result}"
    );
    assert_eq!(result["errors"].as_array().unwrap().len(), 1, "{result}");
    assert!(result["errors"][0].as_str().unwrap().contains("pin 99"));
}

#[tokio::test]
async fn batch_connect_pins_still_draws_valid_routes_next_to_coincident_pairs() {
    let (handler, _dir, path) = setup(SHEET).await;
    let result = serve(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"},
            {"ref1": "R20", "pin1": "2", "ref2": "R21", "pin2": "2"}
        ]}),
    )
    .await;
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["connected_count"], 1, "{result}");
    assert_eq!(
        result["already_connected"],
        json!([{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]),
        "{result}"
    );
    assert_eq!(result["errors"], json!([]), "{result}");
    assert_added_wire(&path, (63.5, 143.51), (81.28, 143.51));
}
