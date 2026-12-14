//! `batch_connect_to_net`'s stub, direction and label options (#701),
//! against a KiCad-resaved sheet. Expected positions are what `main`
//! wrote before the change; see the fixture README.
use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use copperpour_sexp::schematic::LabelKind;
use std::sync::Arc;

const PINS: [(&str, &str); 5] = [
    ("U1", "5"),
    ("U1", "8"),
    ("U1", "4"),
    ("U2", "5"),
    ("R1", "1"),
];

fn ctx() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(ToolRouter::empty()),
    )
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    fixture_named("batch_connect_kicad10.kicad_sch")
}

fn fixture_named(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures")
        .join(name);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sheet.kicad_sch");
    std::fs::copy(src, &path).unwrap();
    (dir, path)
}

fn pins() -> Value {
    json!(PINS
        .iter()
        .map(|(r, n)| json!({ "reference": r, "pin_number": n }))
        .collect::<Vec<_>>())
}

fn body(result: &CallToolResult) -> Value {
    serde_json::from_str(&error_text(result)).unwrap()
}

async fn batch(path: &std::path::Path, options: Value) -> CallToolResult {
    let mut args = json!({ "schematic": path.display().to_string(), "pins": pins() });
    for (k, v) in options.as_object().unwrap() {
        args[k] = v.clone();
    }
    handle_batch_connect_to_net(&args, &ctx()).await.unwrap()
}

/// Wires, labels (kind, position, rotation) and junctions, rounded and
/// sorted, so two files compare by what they draw rather than by UUIDs.
fn drawing(path: &std::path::Path) -> Vec<String> {
    let (_, tree) = read_schematic(path).unwrap();
    let r = |v: f64| format!("{:.3}", v);
    let mut out: Vec<String> = extract_wires(&tree)
        .iter()
        .map(|w| format!("wire {} {} {} {}", r(w.x1), r(w.y1), r(w.x2), r(w.y2)))
        .chain(extract_labels(&tree).iter().map(|l| {
            format!(
                "{:?} {} {} {} {}",
                l.kind,
                l.net,
                r(l.x),
                r(l.y),
                r(l.rotation)
            )
        }))
        .chain(
            copperpour_sexp::schematic::extract_junctions(&tree)
                .iter()
                .map(|j| format!("junction {} {}", r(j.0), r(j.1))),
        )
        .collect();
    out.sort();
    out
}

fn keys(v: &Value) -> BTreeSet<&str> {
    v.as_object().unwrap().keys().map(|k| k.as_str()).collect()
}

fn close(a: &Value, b: f64) -> bool {
    (a.as_f64().unwrap() - b).abs() < 1e-6
}

/// Omitting every new option, or passing its default, writes what `main`
/// wrote: a local label on each pin endpoint, no wire, and the same
/// response keys.
#[tokio::test]
async fn defaults_keep_the_legacy_output() {
    // (x, y, rotation) of each pin's label, as main wrote them.
    let promised = [
        (116.84, 93.98, 0.0),
        (101.6, 86.36, 0.0),
        (101.6, 116.84, 0.0),
        (162.56, 93.98, 180.0),
        (59.69, 63.5, 180.0),
    ];
    for options in [
        json!({ "net_name": "N" }),
        json!({ "net_name": "N", "stub_length": 0, "direction": "auto", "label_type": "net_label" }),
    ] {
        let (_d, path) = fixture();
        let result = batch(&path, options.clone()).await;
        assert!(!result.is_error, "{result:?}");
        let body = body(&result);
        assert_eq!(
            keys(&body),
            BTreeSet::from(["net", "added", "added_count", "errors"]),
            "{options}"
        );
        for (entry, (x, y, rot)) in body["added"].as_array().unwrap().iter().zip(promised) {
            assert_eq!(
                keys(entry),
                BTreeSet::from(["reference", "pin", "x", "y", "rotation"])
            );
            assert!(close(&entry["x"], x) && close(&entry["y"], y), "{entry}");
            assert!(close(&entry["rotation"], rot), "{entry}");
        }

        let (_, tree) = read_schematic(&path).unwrap();
        // Only the fixture's own wire: no stub by default.
        assert_eq!(extract_wires(&tree).len(), 1, "{options}");
        let labels = extract_labels(&tree);
        assert_eq!(labels.len(), 5);
        assert!(labels.iter().all(|l| l.kind == LabelKind::NetLabel));
        for (x, y, rot) in promised {
            assert!(
                labels
                    .iter()
                    .any(
                        |l| copperpour_sexp::geometry::points_coincident(l.x, l.y, x, y, 1e-6)
                            && l.rotation == rot
                    ),
                "{options}: no label at ({x}, {y}) rot {rot}"
            );
        }
    }
}

/// Each explicit option set draws exactly what one `connect_to_net`
/// call per pin draws, and the positions are the ones main's
/// `connect_to_net` wrote.
#[tokio::test]
async fn explicit_options_draw_what_connect_to_net_draws() {
    let single = crate::tools::sch_wiring::tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "connect_to_net")
        .unwrap();
    // (options, first pin's promised stub end, label kind, junctions).
    // U1.5's 2.54 mm stub ends mid-span on the fixture's wire, which
    // needs a junction; the upward stub misses it.
    let cases = [
        (
            json!({ "stub_length": 2.54 }),
            (119.38, 93.98),
            LabelKind::NetLabel,
            1,
        ),
        (
            json!({ "stub_length": 2.54, "label_type": "global_label" }),
            (119.38, 93.98),
            LabelKind::GlobalLabel,
            1,
        ),
        (
            json!({ "stub_length": 5.08, "direction": "up" }),
            (116.84, 88.9),
            LabelKind::NetLabel,
            0,
        ),
    ];
    for (options, (ex, ey), kind, junctions) in cases {
        let (_d, batch_path) = fixture();
        let mut args = options.clone();
        args["net"] = json!("N");
        let result = batch(&batch_path, args.clone()).await;
        assert!(!result.is_error, "{result:?}");
        let body = body(&result);
        let first = &body["added"][0];
        assert!(
            close(&first["label"]["x"], ex) && close(&first["label"]["y"], ey),
            "{first}"
        );
        assert!(
            close(&first["wire"]["x2"], ex) && close(&first["wire"]["y2"], ey),
            "{first}"
        );

        let (_d2, single_path) = fixture();
        for (reference, pin_number) in PINS {
            let mut one = args.clone();
            one["schematic"] = json!(single_path.display().to_string());
            one["reference"] = json!(reference);
            one["pin_number"] = json!(pin_number);
            let r = (single.handler)(&one, Arc::new(ctx())).await.unwrap();
            assert!(!r.is_error, "{r:?}");
        }

        let drawn = drawing(&batch_path);
        assert_eq!(drawn, drawing(&single_path), "{options}");
        // The fixture's own wire plus one stub per pin.
        assert_eq!(
            drawn.iter().filter(|l| l.starts_with("wire ")).count(),
            6,
            "{options}"
        );
        let dots: Vec<_> = drawn
            .iter()
            .filter(|l| l.starts_with("junction "))
            .collect();
        assert_eq!(dots.len(), junctions, "{options}: {dots:?}");
        if junctions == 1 {
            assert_eq!(dots[0], "junction 119.380 93.980");
        }
        let (_, tree) = read_schematic(&batch_path).unwrap();
        assert!(
            extract_labels(&tree).iter().all(|l| l.kind == kind),
            "{options}"
        );
    }
}

/// A stub's label marks the spot, so running the batch again adds
/// neither a second wire nor a second label.
#[tokio::test]
async fn rerunning_a_stubbed_batch_adds_nothing() {
    let (_d, path) = fixture();
    let options = json!({ "net_name": "N", "stub_length": 2.54 });
    assert!(!batch(&path, options.clone()).await.is_error);
    let before = std::fs::read_to_string(&path).unwrap();
    let result = batch(&path, options).await;
    assert!(!result.is_error, "{result:?}");
    assert!(body(&result)["added"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["deduplicated"] == json!(true) && e.get("wire").is_none()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// Two stubs can end on one spot, and a label of the net can already sit
/// at a stub's end. Each pin still gets its own wire; only the label is
/// shared. The wires are the ones main's `connect_to_net` drew, one call
/// per pin, and KiCad's netlist puts all three pins on the net.
#[tokio::test]
async fn stubs_ending_on_one_label_each_get_their_wire() {
    let (_d, path) = fixture_named("batch_connect_facing_kicad10.kicad_sch");
    let args = json!({
        "schematic": path.display().to_string(),
        "net": "N",
        "stub_length": 2.54,
        "pins": [
            { "reference": "R1", "pin_number": "2" },
            { "reference": "R2", "pin_number": "1" },
            { "reference": "R2", "pin_number": "2" }
        ]
    });
    let result = handle_batch_connect_to_net(&args, &ctx()).await.unwrap();
    assert!(!result.is_error, "{result:?}");
    for entry in body(&result)["added"].as_array().unwrap() {
        assert!(entry.get("wire").is_some(), "{entry}");
        assert!(entry.get("deduplicated").is_none(), "{entry}");
    }

    let drawn = drawing(&path);
    let wires: Vec<_> = drawn.iter().filter(|l| l.starts_with("wire ")).collect();
    assert_eq!(
        wires,
        [
            "wire 67.310 63.500 69.850 63.500",
            "wire 72.390 63.500 69.850 63.500",
            "wire 80.010 63.500 82.550 63.500",
        ]
    );
    // The fixture's own label at (82.55, 63.5), and one shared at the
    // meeting point.
    let labels: Vec<_> = drawn
        .iter()
        .filter(|l| l.starts_with("NetLabel "))
        .collect();
    assert_eq!(
        labels,
        [
            "NetLabel N 69.850 63.500 0.000",
            "NetLabel N 82.550 63.500 0.000"
        ]
    );
}

#[tokio::test]
async fn net_is_an_alias_that_must_agree_with_net_name() {
    let (_d, path) = fixture();
    let original = std::fs::read_to_string(&path).unwrap();
    for (options, field) in [
        (json!({ "net_name": "A", "net": "B" }), "net"),
        (json!({}), "net_name"),
    ] {
        let result = batch(&path, options.clone()).await;
        assert!(result.is_error, "{options}");
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original,
            "{options}"
        );
    }
    for options in [
        json!({ "net": "A" }),
        json!({ "net_name": "A", "net": "A" }),
    ] {
        let (_d, path) = fixture();
        let result = batch(&path, options.clone()).await;
        assert!(!result.is_error, "{options}: {result:?}");
        assert_eq!(body(&result)["net"], "A");
    }
}

#[test]
fn schema_refuses_a_negative_stub() {
    let def = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "batch_connect_to_net")
        .unwrap();
    let args = |stub: f64| json!({ "schematic": "s.kicad_sch", "net": "N", "pins": [], "stub_length": stub });
    assert!(def.input_validator.is_valid(&args(0.0)));
    assert!(def.input_validator.is_valid(&args(2.54)));
    assert!(!def.input_validator.is_valid(&args(-1.0)));
}

/// #747: a symbol's size is the difference of its bounds, which `f64`
/// gets wrong in the last digits even when the bounds are clean. On
/// KiCad's `multichannel` demo sheet the old response said
/// `7.6200000000000045` and `20.319999999999993`.
#[tokio::test]
async fn layout_sizes_carry_no_float_noise() {
    let (_d, path) = fixture_named("multichannel_channel_strip.kicad_sch");
    let result = handle_get_layout(&json!({ "schematic": path.display().to_string() }), &ctx())
        .await
        .unwrap();
    let layout = body(&result);
    let noisy = crate::tools::noisy_numbers(&layout);
    assert!(noisy.is_empty(), "reported {noisy:?}");

    let size = |reference: &str, unit: u64| {
        let component = layout["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["reference"] == reference && c["unit"] == unit)
            .unwrap_or_else(|| panic!("{reference} unit {unit} reported"));
        (
            component["bounds"]["width"].clone(),
            component["bounds"]["height"].clone(),
        )
    };
    assert_eq!(size("C12", 1), (json!(7.62), json!(4.064)));
    assert_eq!(size("IC2", 2), (json!(20.32), json!(20.32)));
}

/// #747 through the served dispatch: pin positions and stub ends come back
/// as KiCad places them, not as `54.60999999999999`. The pin positions are
/// KiCad's ERC answer for this file, restated as literals; see the README.
#[tokio::test]
async fn served_responses_report_kicads_coordinates() {
    let (_d, path) = fixture();
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    let call = |name: &'static str, arguments: Value| {
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 747,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                }))
                .await
                .expect("tools/call receives a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_ne!(result["isError"], json!(true), "{name}: {result}");
            let body: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            let noisy = crate::tools::noisy_numbers(&body);
            assert!(noisy.is_empty(), "{name} reported {noisy:?}");
            body
        }
    };
    // (pin, ERC position in mm, stub end 2.54 mm outward).
    let promised = [
        ("U1", "5", (116.84, 93.98), (119.38, 93.98)),
        ("U1", "8", (101.6, 86.36), (101.6, 83.82)),
        ("U1", "4", (101.6, 116.84), (101.6, 119.38)),
        ("U2", "5", (162.56, 93.98), (160.02, 93.98)),
        ("R1", "1", (59.69, 63.5), (57.15, 63.5)),
    ];

    let located = call(
        "batch_get_schematic_pin_locations",
        json!({ "schematic": path.display().to_string(), "references": ["U1", "U2", "R1"] }),
    )
    .await;
    let reported: BTreeMap<(&str, &str), &Value> = located["components"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| {
            let reference = c["reference"].as_str().unwrap();
            c["pins"]
                .as_array()
                .unwrap()
                .iter()
                .map(move |p| ((reference, p["number"].as_str().unwrap()), p))
        })
        .collect();
    for (reference, number, (x, y), _) in promised {
        let pin = reported[&(reference, number)];
        assert_eq!(
            (&pin["x"], &pin["y"]),
            (&json!(x), &json!(y)),
            "{reference}.{number}"
        );
    }

    let added = call(
        "batch_connect_to_net",
        json!({ "schematic": path.display().to_string(), "net_name": "N",
                    "stub_length": 2.54, "pins": pins() }),
    )
    .await;
    let added = added["added"].as_array().unwrap();
    assert_eq!(added.len(), promised.len(), "{added:?}");
    for (entry, (reference, number, (x, y), (lx, ly))) in added.iter().zip(promised) {
        assert_eq!(
            entry["wire"],
            json!({ "x1": x, "y1": y, "x2": lx, "y2": ly }),
            "{reference}.{number}"
        );
        assert_eq!(entry["label"]["x"], json!(lx), "{reference}.{number}");
        assert_eq!(entry["label"]["y"], json!(ly), "{reference}.{number}");
    }
}
