use super::board::{
    back_place_degrees, exact_rule_area_um, hole_inside_copper, pin_rotation,
    roundrect_corner_radius_nm,
};
use super::native::{
    DsnShapeIdentity, OrderedF64, dsn_identity, kicad_prints, normalize_courtyard_outline_polygons,
    parse_dsn_sexp, polygons_trace_roundrect, refuse_repeated_padstack_names, validate_dsn_syntax,
};
use super::outline::outline_arc_points;
use super::writer::{oval_spine, roundrect_outline};
use super::*;
use copperpour_ipc::IpcRoutingRules;
use specctra::read::{ListTokenizer, ReadDsn};
use specctra::structure as dsn;
use std::io::{BufReader, Cursor};

fn rules() -> IpcEffectiveRoutingRules {
    ["GND", "VCC"]
        .into_iter()
        .map(|net| {
            (
                net.to_string(),
                IpcRoutingRules {
                    class_name: "Default".to_string(),
                    constituents: vec!["Default".to_string()],
                    track_width_mm: Some(0.25),
                    clearance_mm: Some(0.2),
                    via_diameter_mm: Some(0.6),
                    via_drill_mm: Some(0.3),
                },
            )
        })
        .collect()
}

fn native_fixture_rules() -> IpcEffectiveRoutingRules {
    let mut rules = rules();
    for rule in rules.values_mut() {
        rule.track_width_mm = Some(0.2);
    }
    rules
}

const STOCK_ROUNDRECT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.kicad_pcb");
const STOCK_ROUNDRECT_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-10.dsn"
);

/// KiCad's default netclass, which every net of the stock fixture uses.
fn stock_rules() -> IpcEffectiveRoutingRules {
    let mut rules = native_fixture_rules();
    let mut sig = rules["VCC"].clone();
    sig.class_name = "Default".to_string();
    rules.insert("SIG".to_string(), sig);
    rules
}

fn stock_roundrect_native() -> String {
    STOCK_ROUNDRECT_NATIVE.to_string()
}

fn stock_export() -> ExportBundle {
    export_dsn(
        Path::new("board.kicad_pcb"),
        STOCK_ROUNDRECT,
        &stock_rules(),
    )
    .unwrap()
}

fn manifest_pads(manifest: &str) -> Vec<ManifestPadstack> {
    let manifest: Manifest = serde_json::from_str(manifest).unwrap();
    manifest
        .padstacks
        .into_iter()
        .filter(|padstack| padstack.purpose == "pad")
        .collect()
}

#[test]
fn stock_roundrect_pads_export_as_polygons() {
    let export = stock_export();

    // Pad sizes and radii KiCad 10.0.6 named in its own export of this
    // board (`RoundRect[T]Pad_<w>x<h>_<r + inflation>_um`), see the README.
    let pads = manifest_pads(&export.manifest)
        .iter()
        .map(|pad| {
            (
                pad.shape,
                pad.size_x_um,
                pad.size_y_um,
                pad.corner_radius_um,
            )
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        pads,
        BTreeSet::from([
            (PadShape::RoundRect, 540, 640, Some(135)),
            (PadShape::RoundRect, 800, 950, Some(200)),
            (PadShape::RoundRect, 900, 950, Some(225)),
        ])
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(
        manifest["supported_profile"]["pad_shapes"],
        serde_json::json!(["circle", "rect", "roundrect", "oval"])
    );
    assert_eq!(export.pad_count, 6);
    assert!(export.dsn.contains("(polygon F.Cu 0"), "{}", export.dsn);
}

#[test]
fn roundrect_outline_encloses_the_pad_within_its_error() {
    for (size_x, size_y, radius) in [(540, 640, 135), (1025, 1400, 250), (600, 600, 300)] {
        let outline = roundrect_outline(size_x as f64, size_y as f64, radius as f64);
        let model = ManifestPadstack {
            name: String::new(),
            purpose: "pad".to_string(),
            shape: PadShape::RoundRect,
            layers: vec!["F.Cu".to_string()],
            size_x_um: size_x,
            size_y_um: size_y,
            corner_radius_um: Some(radius),
            offset_x_nm: None,
            offset_y_nm: None,
            drill_um: None,
            size_nm: None,
            drill_nm: None,
        };
        let (half_x, half_y, r) = (size_x as f64 / 2.0, size_y as f64 / 2.0, radius as f64);
        // Every point of the copper outline is inside the polygon, up to
        // the 0.05 um the DSN's resolution can move a vertex.
        for step in 0..3600 {
            let angle = f64::from(step).to_radians() / 10.0;
            let (cos, sin) = (angle.cos(), angle.sin());
            let copper = (
                (half_x - r).copysign(cos) + r * cos,
                (half_y - r).copysign(sin) + r * sin,
            );
            let outside = outline.windows(2).any(|edge| {
                let (a, b) = (edge[0], edge[1]);
                let cross = (b.0 - a.0) * (copper.1 - a.1) - (b.1 - a.1) * (copper.0 - a.0);
                cross < -0.05 * (b.0 - a.0).hypot(b.1 - a.1)
            });
            assert!(!outside, "{copper:?} outside {size_x}x{size_y} r{radius}");
        }
        let shape = DsnShapeIdentity::Polygon {
            layer: "F.Cu".to_string(),
            points: outline
                .iter()
                .map(|(x, y)| (OrderedF64::new(*x).unwrap(), OrderedF64::new(*y).unwrap()))
                .collect(),
        };
        assert!(polygons_trace_roundrect(&[shape], &model));
    }
}

#[test]
fn native_kicad_roundrect_polygons_are_adopted() {
    let baseline = stock_export();
    let native = stock_roundrect_native();
    let adopted = adopt_native_dsn(baseline, native.clone()).unwrap();

    assert_eq!(adopted.dsn, native);
    let names = manifest_pads(&adopted.manifest)
        .into_iter()
        .map(|pad| (pad.name, pad.corner_radius_um))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            (
                "RoundRect[T]Pad_540.000000x640.000000_135.514000_um_0.000000_0".to_string(),
                Some(135)
            ),
            (
                "RoundRect[T]Pad_800.000000x950.000000_200.761000_um_0.000000_0".to_string(),
                Some(200)
            ),
            (
                "RoundRect[T]Pad_900.000000x950.000000_225.856000_um_0.000000_0".to_string(),
                Some(225)
            ),
        ]
    );
}

const STOCK_HALF_UM: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_stock_half_um.kicad_pcb");
const STOCK_HALF_UM_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_stock_half_um.native-kicad-10.dsn"
);

#[test]
fn stock_half_um_native_dsn_with_courtyards_is_adopted() {
    let baseline = export_dsn(Path::new("board.kicad_pcb"), STOCK_HALF_UM, &stock_rules()).unwrap();
    assert!(baseline.dsn.contains(" -912.5 0)"), "{}", baseline.dsn);
    assert!(baseline.dsn.contains(" 912.5 0)"), "{}", baseline.dsn);

    let adopted = adopt_native_dsn(baseline, STOCK_HALF_UM_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, STOCK_HALF_UM_NATIVE);
    assert!(manifest_pads(&adopted.manifest).iter().any(|pad| {
        pad.name == "RoundRect[T]Pad_1025.000000x1400.000000_250.951000_um_0.000000_0"
            && pad.corner_radius_um == Some(250)
    }));
}

/// Pads of every simple shape with sizes that are not whole micrometres, some of which
/// round to one size, and the DSNs of KiCad 10.0.9 and 11.0.0-rc1 of them (#1916).
const FRACTIONAL_PAD_SIZES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_fractional_pad_sizes.kicad_pcb");
const FRACTIONAL_PAD_SIZES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fractional_pad_sizes.native-kicad-10.dsn"
);
const FRACTIONAL_PAD_SIZES_NATIVE_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fractional_pad_sizes.native-kicad-11.dsn"
);

fn adopt_fractional_pad_sizes(native: String) -> Result<ExportBundle> {
    prepare_export(
        Path::new("board.kicad_pcb"),
        FRACTIONAL_PAD_SIZES,
        &native_fixture_rules(),
    )?
    .adopt_native(native)
}

#[test]
fn native_pads_of_fractional_micrometre_sizes_are_adopted() {
    let adopted = adopt_fractional_pad_sizes(FRACTIONAL_PAD_SIZES_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, FRACTIONAL_PAD_SIZES_NATIVE);
    // KiCad's own names, one padstack for each size; the manifest rounds the sizes.
    let sizes = manifest_pads(&adopted.manifest)
        .into_iter()
        .map(|pad| (pad.name, (pad.size_x_um, pad.size_y_um)))
        .collect::<BTreeMap<_, _>>();
    let named = |name: &str, x, y| (name.to_string(), (x, y));
    assert_eq!(
        sizes,
        BTreeMap::from([
            named("Rect[T]Pad_600.000000x500.000000_um", 600, 500),
            named("Rect[T]Pad_900.100000x950.600000_um", 900, 951),
            named("Rect[T]Pad_900.300000x950.600000_um", 900, 951),
            named("Rect[T]Pad_900.400000x950.600000_um", 900, 951),
            named("Oval[T]Pad_900.400000x950.600000_um", 900, 951),
            named("Oval[T]Pad_950.600000x900.400000_um", 951, 900),
            named("Oval[T]Pad_385.800000x806.155000_um", 386, 806),
            named("Round[T]Pad_900.400000_um", 900, 900),
            named("Round[T]Pad_1234.567000_um", 1235, 1235),
            named(
                "RoundRect[T]Pad_900.100000x950.600000_225.025000_um_0.000000_0",
                900,
                951
            ),
            named(
                "RoundRect[T]Pad_900.300000x950.600000_225.075000_um_0.000000_0",
                900,
                951
            ),
        ])
    );

    // KiCad 11 prints every digit of the numbers KiCad 10 rounds to six figures.
    for (ten, eleven) in [
        ("(circle F.Cu 1234.57)", "(circle F.Cu 1234.567)"),
        ("0 -210.177  0 210.177)", "0 -210.1775  0 210.1775)"),
    ] {
        assert!(FRACTIONAL_PAD_SIZES_NATIVE.contains(ten), "{ten}");
        assert!(FRACTIONAL_PAD_SIZES_NATIVE_11.contains(eleven), "{eleven}");
    }
    adopt_fractional_pad_sizes(FRACTIONAL_PAD_SIZES_NATIVE_11.to_string()).unwrap();

    // The Rust writer writes KiCad's numbers.
    let rust = native_baseline(FRACTIONAL_PAD_SIZES);
    for reference in ["C1", "C2", "C3", "C4"] {
        for number in ["1", "2"] {
            assert_eq!(
                pin_copper(&rust.dsn, reference, number),
                pin_copper(FRACTIONAL_PAD_SIZES_NATIVE, reference, number),
                "{reference}-{number}"
            );
        }
    }
    adopt_native_dsn(rust, FRACTIONAL_PAD_SIZES_NATIVE.to_string()).unwrap();
}

#[test]
fn a_native_pad_a_tenth_of_a_micrometre_off_is_refused() {
    for (own, other, pad) in [
        ("(circle F.Cu 900.4)", "(circle F.Cu 900.5)", "'C4' pin '1'"),
        (
            "(path F.Cu 900.4  0 -25.1",
            "(path F.Cu 900.5  0 -25.1",
            "'C3' pin '1'",
        ),
        (
            "(rect F.Cu -450.15 -475.3 450.15 475.3)",
            "(rect F.Cu -450.05 -475.3 450.05 475.3)",
            "'C2' pin '2'",
        ),
    ] {
        let changed = FRACTIONAL_PAD_SIZES_NATIVE.replacen(own, other, 1);
        assert_ne!(changed, FRACTIONAL_PAD_SIZES_NATIVE, "{own}");
        let error = adopt_fractional_pad_sizes(changed).unwrap_err().to_string();
        assert!(
            error.contains(&format!("changed pad geometry for component {pad}")),
            "{error}"
        );
    }
}

/// A pad's shape on another copper layer is another pad: rect, oval and circle alike.
#[test]
fn a_native_pad_on_another_layer_is_refused() {
    for (own, other, pad) in [
        ("(circle F.Cu 900.4)", "(circle B.Cu 900.4)", "'C4' pin '1'"),
        (
            "(path F.Cu 900.4  0 -25.1",
            "(path B.Cu 900.4  0 -25.1",
            "'C3' pin '1'",
        ),
        (
            "(rect F.Cu -450.15 -475.3 450.15 475.3)",
            "(rect B.Cu -450.15 -475.3 450.15 475.3)",
            "'C2' pin '2'",
        ),
    ] {
        let changed = FRACTIONAL_PAD_SIZES_NATIVE.replacen(own, other, 1);
        assert_ne!(changed, FRACTIONAL_PAD_SIZES_NATIVE, "{own}");
        let error = adopt_fractional_pad_sizes(changed).unwrap_err().to_string();
        assert!(
            error.contains(&format!("changed pad geometry for component {pad}")),
            "{error}"
        );
    }
}

/// Only the board's number, or its six figures with a tie going either way, is KiCad's
/// text of it, also just above a power of ten, where a sixth figure is the coarsest.
#[test]
fn only_kicads_text_of_a_pad_number_matches_it() {
    for (board, native) in [
        (0.0, 0.0),
        (1234.567, 1234.567),
        (1234.567, 1234.57),
        (-210.1775, -210.177),
        (-210.1775, -210.178),
        (999.9996, 1000.0),
        (20000.04, 20000.0),
        (20000.05, 20000.0),
        (20000.05, 20000.1),
    ] {
        assert!(kicad_prints(board, native), "{board} {native}");
    }
    for (board, native) in [
        (0.0, 0.001),
        (1234.567, 1234.56),
        (1234.567, 1234.568),
        (210.1775, -210.1775),
        (20000.0, 20000.1),
        (20000.0, 20000.04),
        (20000.04, 20000.1),
    ] {
        assert!(!kicad_prints(board, native), "{board} {native}");
    }
}

/// KiCad saves a circle's y size as it is and draws the pad from x: 10.0.9 names this one
/// `Round[T]Pad_900.400000_um`.
#[test]
fn a_circle_is_drawn_from_its_x_size() {
    let export = |y| {
        let board =
            FRACTIONAL_PAD_SIZES.replacen("(size 0.9004 0.9004)", &format!("(size 0.9004 {y})"), 1);
        assert_ne!(board, FRACTIONAL_PAD_SIZES);
        prepare_export(
            Path::new("board.kicad_pcb"),
            &board,
            &native_fixture_rules(),
        )
    };
    // This y alone rounds to 899 um.
    let adopted = export("0.89945")
        .unwrap()
        .adopt_native(FRACTIONAL_PAD_SIZES_NATIVE.to_string())
        .unwrap();
    let pads = manifest_pads(&adopted.manifest);
    let circle = pads
        .iter()
        .find(|pad| pad.name == "Round[T]Pad_900.400000_um")
        .unwrap();
    assert_eq!((circle.size_x_um, circle.size_y_um), (900, 900));

    let error = export("0.8994").err().unwrap().to_string();
    assert!(
        error.contains("circle pad C4-1 does not have equal X/Y size"),
        "{error}"
    );
}

#[test]
fn rotated_45_native_dsn_with_nanometre_pins_is_adopted() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn"
    );
    let baseline = native_baseline(source);
    assert!(baseline.dsn.contains("-499.999 0)"), "{}", baseline.dsn);
    let adopted = adopt_native_dsn(baseline, native.to_string()).unwrap();
    assert_eq!(adopted.dsn, native);
}

#[test]
fn native_dsn_pin_shifted_past_resolution_tolerance_is_refused() {
    let baseline =
        || export_dsn(Path::new("board.kicad_pcb"), STOCK_HALF_UM, &stock_rules()).unwrap();
    for within in ["1 -912.6 0)", "1 -912.4 0)"] {
        let shifted = STOCK_HALF_UM_NATIVE.replacen("1 -912.5 0)", within, 1);
        assert_ne!(shifted, STOCK_HALF_UM_NATIVE);
        adopt_native_dsn(baseline(), shifted).unwrap();
    }
    let moved = STOCK_HALF_UM_NATIVE.replacen("1 -912.5 0)", "1 -912.7 0)", 1);
    assert_ne!(moved, STOCK_HALF_UM_NATIVE);
    let error = adopt_native_dsn(baseline(), moved).unwrap_err().to_string();
    assert!(
        error.contains("native DSN changed pin position for component 'R3' pin '1'"),
        "{error}"
    );
}

#[test]
fn invalid_courtyard_outline_polygon_still_fails_syntax_validation() {
    let baseline = export_dsn(Path::new("board.kicad_pcb"), STOCK_HALF_UM, &stock_rules()).unwrap();
    let broken = STOCK_HALF_UM_NATIVE.replacen(
        "(outline (polygon signal 0  1675 -945",
        "(outline (polygon signal 0  not_a_number -945",
        1,
    );
    assert_ne!(broken, STOCK_HALF_UM_NATIVE);
    let error = adopt_native_dsn(baseline, broken).unwrap_err().to_string();
    assert!(
        error.contains("failed Specctra parser validation"),
        "{error}"
    );
}

#[test]
fn multiline_courtyard_polygon_normalizes_outside_quotes_only() {
    let multiline = STOCK_HALF_UM_NATIVE.replacen(
        "(outline (polygon signal 0  1675 -945",
        "(outline\n        (polygon signal 0  1675 -945",
        1,
    );
    validate_dsn_syntax(&multiline, "multiline").unwrap();
    let quoted = r#"(pcb "board (outline (polygon x))" (string_quote "))"#;
    let normalized = normalize_courtyard_outline_polygons(quoted);
    assert_eq!(normalized, quoted);
}

/// Freerouting 2.3.0 routed both exports of the stock board completely;
/// the strict import planner accepts each against its own manifest. It
/// still accepts a `konnect_*` job written before the rename
/// (Copperpour/Copperpour#250), because SES names are checked against the
/// manifest, and refuses an SES paired with the other naming.
#[test]
fn freerouting_sessions_of_stock_roundrect_pads_pass_the_import_planner() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("specctra_stock_roundrect.kicad_pcb");
    std::fs::write(&board_path, STOCK_ROUNDRECT).unwrap();
    let rust = export_dsn(&board_path, STOCK_ROUNDRECT, &stock_rules()).unwrap();
    let native = adopt_native_dsn(rust.clone(), stock_roundrect_native()).unwrap();
    let mut legacy: serde_json::Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.konnect-manifest.json"
    ))
    .unwrap();
    legacy["board_path"] = board_path.to_string_lossy().into();
    let legacy = legacy.to_string();
    let current_ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.freerouting-2.3.0.ses"
    );
    let legacy_ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.konnect.freerouting-2.3.0.ses"
    );
    for (manifest, ses) in [
        (&rust.manifest, current_ses),
        (&legacy, legacy_ses),
        (
            &native.manifest,
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-10.freerouting-2.3.0.ses"
            ),
        ),
    ] {
        let plan =
            crate::specctra_ses::parse_import_plan(&board_path, STOCK_ROUNDRECT, manifest, ses)
                .unwrap();
        let nets = plan
            .tracks
            .iter()
            .map(|track| track.net_name.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(nets, BTreeSet::from(["GND", "SIG", "VCC"]));
    }
    for (manifest, ses, expected) in [
        (&rust.manifest, legacy_ses, "copperpour_image_C1"),
        (&legacy, current_ses, "konnect_image_C1"),
    ] {
        let error =
            crate::specctra_ses::parse_import_plan(&board_path, STOCK_ROUNDRECT, manifest, ses)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains(&format!("changed from '{expected}'")),
            "{error}"
        );
    }
}

/// KiCad keeps equal-sized pads with distinct submicrometre radii apart.
#[test]
fn native_pads_of_fractional_roundrect_radii_are_adopted() {
    let board = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_fractional_roundrect_radius.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_fractional_roundrect_radius.native-kicad-10.dsn"
    );
    let adopted = prepare_export(Path::new("board.kicad_pcb"), board, &native_fixture_rules())
        .unwrap()
        .adopt_native(native.to_string())
        .unwrap();
    assert_eq!(adopted.dsn, native);
    let names = manifest_pads(&adopted.manifest)
        .into_iter()
        .map(|pad| pad.name)
        .collect::<BTreeSet<_>>();
    for radius in ["250.200000", "250.700000"] {
        assert!(names.contains(&format!(
            "RoundRect[T]Pad_1000.000000x1000.000000_{radius}_um_0.000000_0"
        )));
    }
}

/// KiCad 10.0.6 named the stock 0805 padstack (1025 x 1400 um,
/// `roundrect_rratio 0.243902`) `RoundRect[T]Pad_..._250.951000_um`:
/// radius 250 um plus 0.951 um of growth. A plain floor of 249.99955
/// would give 249.
#[test]
fn roundrect_corner_radius_follows_kicad_rounding() {
    let pad = |ratio: &str| {
        parse_sexp(&format!(
            "(pad \"1\" smd roundrect (size 1.025 1.4) (roundrect_rratio {ratio}))"
        ))
        .unwrap()
    };
    assert_eq!(
        roundrect_corner_radius_nm(&pad("0.243902"), 1_025_000, 1_400_000, "R2-1").unwrap(),
        250_000
    );
    let error = roundrect_corner_radius_nm(&pad("0.6"), 1_025_000, 1_400_000, "R2-1")
        .unwrap_err()
        .to_string();
    assert!(error.contains("outside 0..=0.5"), "{error}");
}

/// KiCad's own polygon for the 0402 pad traces that pad, and no pad a few
/// micrometres larger, smaller, or rounder.
#[test]
fn kicad_roundrect_polygon_traces_only_its_own_pad() {
    let native = dsn_identity(&parse_dsn_sexp(&stock_roundrect_native()).unwrap()).unwrap();
    let shapes =
        &native.padstacks["RoundRect[T]Pad_540.000000x640.000000_135.514000_um_0.000000_0"];
    let model = |size_x_um, size_y_um, corner_radius_um| ManifestPadstack {
        name: String::new(),
        purpose: "pad".to_string(),
        shape: PadShape::RoundRect,
        layers: vec!["F.Cu".to_string()],
        size_x_um,
        size_y_um,
        corner_radius_um: Some(corner_radius_um),
        offset_x_nm: None,
        offset_y_nm: None,
        drill_um: None,
        size_nm: None,
        drill_nm: None,
    };
    assert!(polygons_trace_roundrect(shapes, &model(540, 640, 135)));
    assert!(!polygons_trace_roundrect(shapes, &model(550, 650, 137)));
    assert!(!polygons_trace_roundrect(shapes, &model(530, 630, 132)));
    // Within the arc error everywhere, but 1.5 um short of each side.
    assert!(!polygons_trace_roundrect(shapes, &model(544, 644, 135)));
    // KiCad's sharper corners stand about 4 um outside a 145 um corner.
    assert!(!polygons_trace_roundrect(shapes, &model(540, 640, 145)));

    // KiCad 11 draws the corners outside the arc instead of growing the pad.
    let native = dsn_identity(&parse_dsn_sexp(STOCK_ROUNDRECT_NATIVE_11).unwrap()).unwrap();
    let shapes =
        &native.padstacks["RoundRect[T]Pad_540.000000x640.000000_135.000000_um_0.000000_0"];
    assert!(polygons_trace_roundrect(shapes, &model(540, 640, 135)));
    for (x, y, radius) in [
        (550, 650, 137),
        (530, 630, 132),
        (544, 644, 135),
        (540, 640, 145),
    ] {
        assert!(!polygons_trace_roundrect(shapes, &model(x, y, radius)));
    }
    let trace = |outline: &str, size_x_um, size_y_um, radius_um| {
        let numbers = outline
            .split_whitespace()
            .map(|number| OrderedF64::new(number.parse().unwrap()).unwrap())
            .collect::<Vec<_>>();
        let points = numbers.chunks(2).map(|xy| (xy[0], xy[1])).collect();
        let layer = "F.Cu".to_string();
        let shape = DsnShapeIdentity::Polygon { layer, points };
        polygons_trace_roundrect(&[shape], &model(size_x_um, size_y_um, radius_um))
    };
    // A rectangle and a rhombus as wide and as high as the pad.
    let rectangle = "-270 -320 270 -320 270 320 -270 320 -270 -320";
    assert!(!trace(rectangle, 540, 640, 135));
    let rhombus = "0 -320 270 0 0 320 -270 0 0 -320";
    assert!(!trace(rhombus, 540, 640, 135));
    // KiCad 11's polygon of a 500 um corner cuts it short beside each side, where the
    // middle of that edge stands 2.8 um outside the arc.
    let cut_short = "-1000 697.828 -993.598 757.376 -943.353 892.089 -857.189 1007.189 -742.089 1093.353 \
        -607.376 1143.598 -547.828 1150 547.828 1150 607.376 1143.598 742.089 1093.353 857.189 \
        1007.189 943.353 892.089 993.598 757.376 1000 697.828 1000 -697.828 993.598 -757.376 \
        943.353 -892.089 857.189 -1007.189 742.089 -1093.353 607.376 -1143.598 547.828 -1150 \
        -547.828 -1150 -607.376 -1143.598 -742.089 -1093.353 -857.189 -1007.189 -943.353 \
        -892.089 -993.598 -757.376 -1000 -697.828 -1000 697.828";
    assert!(trace(cut_short, 2000, 2300, 500));
    assert!(!trace(cut_short, 2000, 2300, 490));
}

/// KiCad 11.0.0-rc1's `RunBoardJobExportSpecctraDsn` of boards KiCad 10 exported too.
const STOCK_ROUNDRECT_NATIVE_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-11.dsn"
);
const CIRCLE_NATIVE_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-11.dsn"
);
const ZONES_NATIVE_11: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-11.dsn");
const ZONES_SES_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-11.freerouting-2.6.0.ses"
);
const FILL_ONLY_NATIVE_11: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fill_only_rule_area.native-kicad-11.dsn"
);

fn adopt_native_source(
    source: &str,
    rules: &IpcEffectiveRoutingRules,
    native: String,
) -> Result<ExportBundle> {
    prepare_export(Path::new("board.kicad_pcb"), source, rules)?.adopt_native(native)
}

/// KiCad 11 writes board edges as keep-outs, rounded corners outside their arc, copper
/// zones as wiring polygons and no keep-out for a fill-only rule area.
#[test]
fn kicad_11_native_dsns_are_adopted_as_written() {
    for (source, rules, native) in [
        (NATIVE_CIRCLE, native_fixture_rules(), CIRCLE_NATIVE_11),
        (STOCK_ROUNDRECT, stock_rules(), STOCK_ROUNDRECT_NATIVE_11),
        (ZONES, native_fixture_rules(), ZONES_NATIVE_11),
        (FILL_ONLY, native_fixture_rules(), FILL_ONLY_NATIVE_11),
    ] {
        let adopted = adopt_native_source(source, &rules, native.to_string()).unwrap();
        assert_eq!(adopted.dsn, native);
        assert_eq!(adopted.native_keepouts_dropped, 0);
    }
}

/// The zones of a KiCad 11 DSN must be the board's, though KiCad starts their outlines
/// at another vertex, and a window in one must be a rule area's outline.
#[test]
fn a_kicad_11_dsn_with_other_zones_is_refused() {
    let changed = "native DSN changed the copper-zone planes";
    let window = "native DSN has a copper-zone window that is no rule area of the board";
    let zone = ZONES_NATIVE_11
        .lines()
        .skip_while(|line| !line.contains("(wire (polygon In2.Cu"))
        .take(2)
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    for (label, source, native, from, to, expected) in [
        (
            "moved",
            ZONES,
            ZONES_NATIVE_11,
            "82000 -60000",
            "82000 -60002",
            changed,
        ),
        (
            "renetted",
            ZONES,
            ZONES_NATIVE_11,
            "(net VCC)(type protect)",
            "(net GND)(type protect)",
            changed,
        ),
        (
            "relayered",
            ZONES,
            ZONES_NATIVE_11,
            "(polygon In2.Cu",
            "(polygon B.Cu",
            changed,
        ),
        (
            "dropped",
            ZONES,
            ZONES_NATIVE_11,
            zone.as_str(),
            "",
            changed,
        ),
        (
            "spiked",
            ZONES,
            ZONES_NATIVE_11,
            "82000 -60000",
            "82000 -60000 85000 -60000 85000 -50000 85000 -60000",
            changed,
        ),
        (
            "extra plane",
            ZONES,
            ZONES_NATIVE_11,
            "(keepout",
            "(plane VCC (polygon F.Cu 0 90000 -40000 95000 -40000 95000 -45000 90000 -40000)) (keepout",
            changed,
        ),
        (
            "window",
            FILL_ONLY,
            FILL_ONLY_NATIVE_11,
            "118000 -42000",
            "118000 -43000",
            window,
        ),
    ] {
        let edited = native.replacen(from, to, 1);
        assert_ne!(edited, native, "{label}");
        let error = adopt_native_source(source, &native_fixture_rules(), edited)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{label}: {error}");
    }
}

/// Freerouting repeats the zones of a KiCad 11 DSN in its session. They are no new
/// copper, and one on a net or layer where the board has no zone is refused.
#[test]
fn a_session_may_repeat_only_the_zones_of_the_board() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_zones.kicad_pcb");
    std::fs::write(&board, ZONES).unwrap();
    let adopted = prepare_export(&board, ZONES, &native_fixture_rules())
        .unwrap()
        .adopt_native(ZONES_NATIVE_11.to_string())
        .unwrap();
    let import = |session: &str| {
        crate::specctra_ses::parse_import_plan(&board, ZONES, &adopted.manifest, session)
    };
    let plan = import(ZONES_SES_11).unwrap();
    assert_eq!((plan.tracks.len(), plan.vias.len()), (3, 3));

    let outline = "            810000 -690000\n            1290000 -690000\n            1290000 -310000\n            810000 -310000\n          )\n";
    let window = format!(
        "{outline}          (window\n            (polygon In2.Cu 0 1 1 2 1 2 2)\n          )\n"
    );
    let windowed = ZONES_SES_11.replacen(outline, &window, 1);
    assert_ne!(windowed, ZONES_SES_11);
    assert_eq!(import(&windowed).unwrap().tracks.len(), 3);

    for (from, to, net, layer) in [
        // VCC has a zone on In2.Cu only, GND on every layer but In2.Cu.
        ("(polygon In2.Cu", "(polygon B.Cu", "VCC", "B.Cu"),
        ("(polygon B.Cu", "(polygon In2.Cu", "GND", "In2.Cu"),
        ("(net VCC", "(net GND", "GND", "In2.Cu"),
    ] {
        let edited = ZONES_SES_11.replacen(from, to, 1);
        assert_ne!(edited, ZONES_SES_11);
        let error = import(&edited).unwrap_err().to_string();
        let expected = format!(
            "SES has a copper area on net '{net}' on layer '{layer}', where the board has no zone"
        );
        assert!(error.contains(&expected), "{from}: {error}");
    }
}

/// KiCad 11.0.0-rc1 gives a zone a window for a fill rule area on another layer: for this
/// board, with the area on F.Cu and the zone on B.Cu, it wrote the fixture's DSN again.
#[test]
fn a_kicad_11_window_of_a_rule_area_on_another_layer_is_adopted() {
    let (board, areas) = FILL_ONLY.split_at(FILL_ONLY.find("\t(zone").unwrap());
    let area = areas.replacen(r#"(layers "F.Cu" "B.Cu")"#, r#"(layers "F.Cu")"#, 1);
    assert_ne!(area, areas);
    let source = format!("{board}{area}");
    assert!(FILL_ONLY_NATIVE_11.contains("(window (polygon B.Cu"));
    let native = FILL_ONLY_NATIVE_11.to_string();
    let export = adopt_native_source(&source, &native_fixture_rules(), native).unwrap();
    assert_eq!(export.dsn, FILL_ONLY_NATIVE_11);
    let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest.rule_areas[0].layers, ["F.Cu"]);
    assert_eq!(manifest.zones[0].layer, "B.Cu");
}

/// The board model rounds a zone's vertices to the micrometre; KiCad 11 does not.
#[test]
fn a_kicad_11_zone_off_the_micrometre_grid_is_adopted() {
    let board = ZONES.replacen("(xy 82 60)", "(xy 82.0004 60.0004)", 1);
    assert_ne!(board, ZONES);
    let native = ZONES_NATIVE_11.replace("82000 -60000", "82000.4 -60000.4");
    assert_ne!(native, ZONES_NATIVE_11);
    adopt_native_source(&board, &native_fixture_rules(), native).unwrap();
}

#[test]
fn native_roundrect_of_another_size_is_refused() {
    let baseline = stock_export();
    // R1's pins point at the 0603 padstack in the native file.
    let native = stock_roundrect_native();
    let moved = native.replace(
        "(pin RoundRect[T]Pad_540.000000x640.000000_135.514000_um_0.000000_0 1",
        "(pin RoundRect[T]Pad_900.000000x950.000000_225.856000_um_0.000000_0 1",
    );
    assert_ne!(moved, native);
    let error = adopt_native_dsn(baseline, moved).unwrap_err().to_string();
    assert!(
        error.contains("changed pad geometry for component 'R1' pin '1'"),
        "{error}"
    );
}

#[test]
fn chamfered_roundrect_pad_is_refused() {
    let source = STOCK_ROUNDRECT.replacen(
        "(roundrect_rratio 0.25)",
        "(roundrect_rratio 0.25)\n\t\t\t(chamfer_ratio 0.2)\n\t\t\t(chamfer top_left)",
        1,
    );
    assert_ne!(source, STOCK_ROUNDRECT);
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &stock_rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("chamfered corners"), "{error}");
}

fn native_baseline(source: &str) -> ExportBundle {
    export_dsn(
        Path::new("board.kicad_pcb"),
        source,
        &native_fixture_rules(),
    )
    .unwrap()
}

/// KiCad's stock JST SH `1MP` connector as J1: pad 1 on VCC, pad 2 and
/// both `MP` pads on GND (#338). See its README.
const DUPLICATE_MP: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.kicad_pcb");
/// The two `MP` pads' UUIDs, in the order that names them `MP` and `MP@1`.
const MP_UUIDS: [&str; 2] = [
    "550c489f-8422-4919-91a6-15d69b43a49a",
    "ce9e8222-11b6-4e53-9716-46236e235ef7",
];

fn export_board(source: &str) -> Result<ExportBundle> {
    export_dsn(Path::new("board.kicad_pcb"), source, &rules())
}

/// J1's manifest pins as (pad number, pad UUID, DSN pin, net).
fn j1_pins(bundle: &ExportBundle) -> Vec<(String, String, String, Option<String>)> {
    let manifest: Manifest = serde_json::from_str(&bundle.manifest).unwrap();
    manifest
        .components
        .into_iter()
        .find(|component| component.reference == "J1")
        .unwrap()
        .pads
        .into_iter()
        .map(|pin| (pin.pad_number, pin.pad_uuid.unwrap(), pin.dsn_pin, pin.net))
        .collect()
}

/// `source` with `edit` applied to the pad block holding `uuid`.
fn edit_pad(source: &str, uuid: &str, edit: impl Fn(&str) -> String) -> String {
    let at = source.find(uuid).unwrap();
    let start = source[..at].rfind("\t\t(pad ").unwrap();
    let end = at + source[at..].find("\n\t\t)").unwrap() + "\n\t\t)".len();
    format!(
        "{}{}{}",
        &source[..start],
        edit(&source[start..end]),
        &source[end..]
    )
}

fn pin(
    number: &str,
    uuid: &str,
    dsn: &str,
    net: Option<&str>,
) -> (String, String, String, Option<String>) {
    (
        number.into(),
        uuid.into(),
        dsn.into(),
        net.map(String::from),
    )
}

/// Two pads share `MP`, both on GND: each is its own DSN pin on GND,
/// named as KiCad's exporter names them, and the manifest records which
/// physical pad each name is (#338).
#[test]
fn repeated_mp_pads_export_as_two_pins_on_their_net() {
    let bundle = export_board(DUPLICATE_MP).unwrap();
    assert_eq!(bundle.pad_count, 8);
    assert!(
        bundle
            .dsn
            .contains("(pin copperpour_pad_0003 MP -1800 -1875)"),
        "{}",
        bundle.dsn
    );
    assert!(
        bundle
            .dsn
            .contains("(pin copperpour_pad_0003 MP@1 1800 -1875)"),
        "{}",
        bundle.dsn
    );
    assert!(
        bundle.dsn.contains("(pins J1-2 J1-MP J1-MP@1 R1-2 R2-1)"),
        "{}",
        bundle.dsn
    );
    let manifest: serde_json::Value = serde_json::from_str(&bundle.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    assert_eq!(
        j1_pins(&bundle),
        [
            pin(
                "1",
                "95236974-fb55-4796-a22a-73703cb8f5cf",
                "J1-1",
                Some("VCC")
            ),
            pin(
                "2",
                "3078e2f7-2337-4b75-95e4-f648e3e3ed38",
                "J1-2",
                Some("GND")
            ),
            pin("MP", MP_UUIDS[0], "J1-MP", Some("GND")),
            pin("MP", MP_UUIDS[1], "J1-MP@1", Some("GND")),
        ]
    );
    // A number one pad has keeps its name: nothing changes there.
    let two = export_board(include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
    ))
    .unwrap();
    assert!(
        two.dsn.contains("(pins R1-2 R2-1)") || two.dsn.contains("(pins R1-1 R2-2)"),
        "{}",
        two.dsn
    );
    assert!(!two.dsn.contains('@'), "{}", two.dsn);
}

/// The names follow the pads' UUIDs, not the order the file lists them.
#[test]
fn repeated_pad_names_do_not_depend_on_pad_order() {
    let first = edit_pad(DUPLICATE_MP, MP_UUIDS[0], |block| block.to_string());
    let second_block = {
        let at = DUPLICATE_MP.find(MP_UUIDS[1]).unwrap();
        let start = DUPLICATE_MP[..at].rfind("\t\t(pad ").unwrap();
        let end = at + DUPLICATE_MP[at..].find("\n\t\t)").unwrap() + "\n\t\t)".len();
        DUPLICATE_MP[start..end].to_string()
    };
    // Move the second MP block in front of the first.
    let without = DUPLICATE_MP.replacen(&format!("\n{second_block}"), "", 1);
    let first_start = without
        .find(MP_UUIDS[0])
        .map(|at| without[..at].rfind("\t\t(pad ").unwrap())
        .unwrap();
    let swapped = format!(
        "{}{second_block}\n{}",
        &without[..first_start],
        &without[first_start..]
    );
    assert_ne!(swapped, first);
    assert!(swapped.find(MP_UUIDS[1]) < swapped.find(MP_UUIDS[0]));
    let original = export_board(DUPLICATE_MP).unwrap();
    let reordered = export_board(&swapped).unwrap();
    assert_eq!(reordered.dsn, original.dsn);
    assert_eq!(j1_pins(&reordered), j1_pins(&original));
}

/// Pads sharing a number on different nets stay separate pins, each on
/// its own net; pads sharing a number on no net are exported, on no net.
#[test]
fn repeated_signal_and_netless_pads_keep_their_own_nets() {
    let as_one = |block: &str| block.replace("(pad \"MP\"", "(pad \"1\"");
    let signal = edit_pad(
        &edit_pad(DUPLICATE_MP, MP_UUIDS[0], as_one),
        MP_UUIDS[1],
        as_one,
    );
    let bundle = export_board(&signal).unwrap();
    assert_eq!(
        j1_pins(&bundle),
        [
            pin("1", MP_UUIDS[0], "J1-1", Some("GND")),
            pin(
                "1",
                "95236974-fb55-4796-a22a-73703cb8f5cf",
                "J1-1@1",
                Some("VCC")
            ),
            pin("1", MP_UUIDS[1], "J1-1@2", Some("GND")),
            pin(
                "2",
                "3078e2f7-2337-4b75-95e4-f648e3e3ed38",
                "J1-2",
                Some("GND")
            ),
        ]
    );
    assert!(
        bundle.dsn.contains("(pins J1-1 J1-1@2 J1-2 R1-2 R2-1)"),
        "{}",
        bundle.dsn
    );
    assert!(
        bundle.dsn.contains("(pins J1-1@1 R1-1 R2-2)"),
        "{}",
        bundle.dsn
    );

    let netless = |block: &str| block.replace("\t\t\t(net \"GND\")\n", "");
    let netless = edit_pad(
        &edit_pad(DUPLICATE_MP, MP_UUIDS[0], netless),
        MP_UUIDS[1],
        netless,
    );
    let bundle = export_board(&netless).unwrap();
    assert_eq!(
        &j1_pins(&bundle)[2..],
        [
            pin("MP", MP_UUIDS[0], "J1-MP", None),
            pin("MP", MP_UUIDS[1], "J1-MP@1", None),
        ]
    );
    assert!(bundle.dsn.contains("MP@1 1800 -1875)"), "{}", bundle.dsn);
    assert!(
        bundle.dsn.contains("(pins J1-2 R1-2 R2-1)"),
        "{}",
        bundle.dsn
    );
}

/// A name the suffix would give that is another pad's number, a pad
/// without a UUID, and a UUID two pads share are refused.
#[test]
fn ambiguous_pad_identities_are_refused() {
    let collides = edit_pad(
        DUPLICATE_MP,
        "3078e2f7-2337-4b75-95e4-f648e3e3ed38",
        |block| block.replace("(pad \"2\"", "(pad \"MP@1\""),
    );
    let error = export_board(&collides).unwrap_err().to_string();
    assert!(
        error.contains("its DSN name 'MP@1' is another pad's number"),
        "{error}"
    );

    let no_uuid = edit_pad(DUPLICATE_MP, MP_UUIDS[1], |block| {
        block.replace(&format!("\t\t\t(uuid \"{}\")\n", MP_UUIDS[1]), "")
    });
    let error = export_board(&no_uuid).unwrap_err().to_string();
    assert!(error.contains("pad J1-MP has no UUID"), "{error}");

    let shared = DUPLICATE_MP.replace(MP_UUIDS[1], MP_UUIDS[0]);
    let error = export_board(&shared).unwrap_err().to_string();
    assert!(
        error.contains(&format!("repeats the UUID {}", MP_UUIDS[0])),
        "{error}"
    );
}

/// FreeRouting 2.3.0 routed the fixture's export, reading `J1-MP` and
/// `J1-MP@1` as two pins on GND, and the strict import planner accepts
/// its session: GND tracks end on both `MP` pads (#338).
#[test]
fn freerouting_routes_both_repeated_pads_and_the_planner_accepts_it() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_duplicate_mp.kicad_pcb");
    std::fs::write(&board, DUPLICATE_MP).unwrap();
    let bundle = export_dsn(&board, DUPLICATE_MP, &rules()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        DUPLICATE_MP,
        &bundle.manifest,
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.freerouting-2.3.0.ses"
        ),
    )
    .unwrap();
    let gnd_ends = plan
        .tracks
        .iter()
        .filter(|track| track.net_name == "GND")
        .flat_map(|track| [(track.x1_mm, track.y1_mm), (track.x2_mm, track.y2_mm)])
        .collect::<Vec<_>>();
    // J1 sits at (105, 60); its MP pads at x 105 -/+ 1.8, y 60 + 1.875.
    for pad in [(103.2, 61.875), (106.8, 61.875)] {
        assert!(
            gnd_ends
                .iter()
                .any(|end| (end.0 - pad.0).abs() < 1e-6 && (end.1 - pad.1).abs() < 1e-6),
            "no GND track ends on the MP pad at {pad:?}: {gnd_ends:?}"
        );
    }
}

/// KiCad's stock through-hole JST PH as J1, turned 90 degrees, whose pad
/// 2 is oval, and R3 and R4 with oval SMD pads: tall, wide and
/// equal-sided (#384). See its README.
const OVAL_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_oval_pads.kicad_pcb");
const OVAL_PADS_NATIVE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_oval_pads.native-kicad-10.dsn");

/// An oval pad is the `path` KiCad's own exporter writes: the shorter
/// side as its width, along the longer axis, on each copper layer.
#[test]
fn oval_pads_export_as_kicad_writes_them() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), OVAL_PADS, &rules()).unwrap();
    for (ours, kicad) in [
        (
            "(path F.Cu 1200 0 -275 0 275)",
            "(path F.Cu 1200  0 -275  0 275)",
        ),
        (
            "(path B.Cu 1200 0 -275 0 275)",
            "(path B.Cu 1200  0 -275  0 275)",
        ),
        (
            "(path F.Cu 600 0 -150 0 150)",
            "(path F.Cu 600  0 -150  0 150)",
        ),
        (
            "(path F.Cu 600 -150 0 150 0)",
            "(path F.Cu 600  -150 0  150 0)",
        ),
        ("(path F.Cu 700 0 0 0 0)", "(path F.Cu 700  0 0  0 0)"),
    ] {
        assert!(
            OVAL_PADS_NATIVE.contains(kicad),
            "KiCad's DSN lacks {kicad}"
        );
        assert!(
            bundle.dsn.contains(ours),
            "{ours} missing from\n{}",
            bundle.dsn
        );
    }
    let manifest: serde_json::Value = serde_json::from_str(&bundle.manifest).unwrap();
    let ovals = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|padstack| padstack["shape"] == "oval")
        .map(|padstack| {
            (
                padstack["size_x_um"].as_i64().unwrap(),
                padstack["size_y_um"].as_i64().unwrap(),
            )
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        ovals,
        BTreeSet::from([(600, 900), (700, 700), (900, 600), (1200, 1750)])
    );
    assert!(
        manifest["supported_profile"]["pad_shapes"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("oval"))
    );
}

#[test]
fn an_oval_spine_runs_along_the_longer_side() {
    assert_eq!(oval_spine(600.0, 900.0), [(0.0, -150.0), (0.0, 150.0)]);
    assert_eq!(oval_spine(900.0, 600.0), [(-150.0, 0.0), (150.0, 0.0)]);
    assert_eq!(oval_spine(700.0, 700.0), [(0.0, 0.0), (0.0, 0.0)]);
}

/// Three connectors with plated slots, built in `pcbnew` (see its README): J1, turned 90
/// degrees, has a rectangle with a `1 x 0.6` mm slot and an oval with a `0.75 x 1.2` mm
/// slot; J2 has a rectangle with an oval drill of equal sides, which KiCad writes as one
/// number, and an oval with a round drill; J3 has the copper of J1's two pads with narrower
/// drills (a `1 x 0.5` mm slot, a round `0.5` mm), which KiCad gives J1's padstacks.
const SLOTTED_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slotted_pads.kicad_pcb");
const SLOTTED_PADS_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_pads.native-kicad-10.dsn"
);

/// One connector whose pad 1 is a `1.2 x 1.75` mm rectangle with a hole as wide as its
/// copper (a `1.2 x 0.6` mm slot, or a round `1.2` mm drill) or as long as its copper (a
/// `0.75 x 1.75` mm slot); or whose copper, shifted off its hole, no longer covers it: a round
/// drill shifted along x, a slot along y, and on a `1.6` mm circle a round drill shifted
/// along both axes and a slot shifted across its length, which a test of the copper's
/// bounding box passes.
const SLOT_EQUALS_COPPER_X: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slot_equals_copper_x.kicad_pcb");
const SLOT_EQUALS_COPPER_Y: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slot_equals_copper_y.kicad_pcb");
const ROUND_DRILL_EQUALS_COPPER: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_round_drill_equals_copper.kicad_pcb"
);
const OFFSET_LEAVES_HOLE_X: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_offset_leaves_hole_x.kicad_pcb");
const OFFSET_LEAVES_HOLE_Y: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_offset_leaves_hole_y.kicad_pcb");
const OFFSET_LEAVES_HOLE_CIRCLE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_offset_leaves_hole_circle.kicad_pcb"
);
const OFFSET_LEAVES_SLOT_CIRCLE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_offset_leaves_slot_circle.kicad_pcb"
);

/// The drill a manifest records for each pad, by `<reference>-<number>`.
fn pin_drills(manifest: &str) -> BTreeMap<String, Option<i64>> {
    let manifest: Manifest = serde_json::from_str(manifest).unwrap();
    manifest
        .components
        .iter()
        .flat_map(|component| {
            component.pads.iter().map(|pin| {
                (
                    format!("{}-{}", component.reference, pin.pad_number),
                    pin.drill_um,
                )
            })
        })
        .collect()
}

/// A padstack of a DSN, from its `(padstack` to its closing line.
fn padstack_block<'a>(dsn: &'a str, name: &str) -> &'a str {
    let start = dsn.find(&format!("(padstack {name}\n")).unwrap();
    &dsn[start..start + dsn[start..].find("\n    )").unwrap()]
}

/// The copper a DSN gives a pad: the shapes of the padstack its pin names, in one line.
fn pin_copper(dsn: &str, reference: &str, number: &str) -> String {
    let place = dsn.find(&format!("(place {reference} ")).unwrap();
    let component = dsn[..place].rfind("(component ").unwrap() + "(component ".len();
    let image = dsn[component..].split_whitespace().next().unwrap();
    let image_at = dsn.find(&format!("(image {image}\n")).unwrap();
    let image_block = &dsn[image_at..image_at + dsn[image_at..].find("\n    )").unwrap()];
    // A pin with a rotation is written over several lines.
    let flat = image_block.split_whitespace().collect::<Vec<_>>().join(" ");
    let padstack = flat
        .split("(pin ")
        .skip(1)
        .find_map(|pin| {
            let mut words = pin.split_whitespace();
            let padstack = words.next()?;
            let first = words.next()?;
            let number_word = if first == "(rotate" {
                words.nth(1)?
            } else {
                first
            };
            (number_word == number).then_some(padstack)
        })
        .unwrap_or_else(|| panic!("no pin {number} in {image_block}"));
    let shapes = padstack_block(dsn, padstack).split_once('\n').unwrap().1;
    shapes
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("( ", "(")
        .replace(" )", ")")
}

/// A pad with an oval drill (a slot) is the copper KiCad's own exporter writes, which has
/// no drill, round or oval; the manifest records the slot's shorter side.
#[test]
fn slotted_pads_export_the_copper_kicad_writes() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), SLOTTED_PADS, &rules()).unwrap();
    for (reference, number) in [
        ("J1", "1"),
        ("J1", "2"),
        ("J2", "1"),
        ("J2", "2"),
        ("J3", "1"),
        ("J3", "2"),
    ] {
        assert_eq!(
            pin_copper(&bundle.dsn, reference, number),
            pin_copper(SLOTTED_PADS_NATIVE, reference, number),
            "{reference}-{number}"
        );
    }
    assert_eq!(
        pin_copper(&bundle.dsn, "J1", "1"),
        "(shape (rect F.Cu -600 -875 600 875)) (shape (rect B.Cu -600 -875 600 875)) (attach off)"
    );
    assert_eq!(
        pin_copper(&bundle.dsn, "J1", "2"),
        "(shape (path F.Cu 1200 0 -275 0 275)) (shape (path B.Cu 1200 0 -275 0 275)) (attach off)"
    );
    let drills = pin_drills(&bundle.manifest);
    for (pin, drill) in [
        ("J1-1", 600),
        ("J1-2", 750),
        ("J2-1", 800),
        ("J2-2", 750),
        ("J3-1", 500),
        ("J3-2", 500),
    ] {
        assert_eq!(drills[pin], Some(drill), "{pin}: {drills:?}");
    }
}

/// KiCad's DSN of the board is adopted, as `native_bridge_mode` `prefer` and `require` do,
/// and the manifest keeps each pad's drill.
#[test]
fn a_native_dsn_of_slotted_pads_is_adopted() {
    let adopted = prepare_export(
        Path::new("board.kicad_pcb"),
        SLOTTED_PADS,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(SLOTTED_PADS_NATIVE.to_string()))
    .unwrap();
    assert_eq!(adopted.dsn, SLOTTED_PADS_NATIVE);
    let drills = pin_drills(&adopted.manifest);
    for (pin, drill) in [
        ("J1-1", 600),
        ("J1-2", 750),
        ("J2-1", 800),
        ("J2-2", 750),
        ("J3-1", 500),
        ("J3-2", 500),
    ] {
        assert_eq!(drills[pin], Some(drill), "{pin}: {drills:?}");
    }
}

/// KiCad writes an oval drill of equal sides as one number; both sides are that number.
#[test]
fn a_one_number_oval_drill_is_read_as_equal_sides() {
    assert!(SLOTTED_PADS.contains("(drill oval 0.8)"));
    let bundle = export_dsn(Path::new("board.kicad_pcb"), SLOTTED_PADS, &rules()).unwrap();
    assert_eq!(pin_drills(&bundle.manifest)["J2-1"], Some(800));
    // As wide as its copper, it is refused with both sides 1400.
    let wide = SLOTTED_PADS.replacen("(drill oval 0.8)", "(drill oval 1.4)", 1);
    assert_ne!(wide, SLOTTED_PADS);
    let error = export_dsn(Path::new("board.kicad_pcb"), &wide, &rules())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pad J2-1 hole 1400 um is not smaller than its copper size"),
        "{error}"
    );
}

/// A slot lies inside its copper on each axis of the pad, as a round drill does: the
/// router sees the copper alone. A hole as large as the copper is refused.
#[test]
fn a_slot_not_smaller_than_its_copper_is_refused() {
    for (board, refusal) in [
        (
            SLOT_EQUALS_COPPER_X,
            "pad J1-1 slot 1200 x 600 um is not smaller than its copper size",
        ),
        (
            SLOT_EQUALS_COPPER_Y,
            "pad J1-1 slot 750 x 1750 um is not smaller than its copper size",
        ),
    ] {
        let error = export_dsn(Path::new("board.kicad_pcb"), board, &rules())
            .unwrap_err()
            .to_string();
        assert!(error.contains(refusal), "{error}");
    }
}

/// A round drill as wide as its copper is refused, with the message it has always had.
#[test]
fn a_round_drill_not_smaller_than_its_copper_is_refused() {
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        ROUND_DRILL_EQUALS_COPPER,
        &rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("pad J1-1 drill 1200 um is not smaller than its copper size"),
        "{error}"
    );
}

/// Drill and copper are compared to the nanometre: neither is rounded towards the other.
#[test]
fn a_fractional_drill_as_wide_as_its_copper_is_refused() {
    let board = |size, drill| {
        let board = ROUND_DRILL_EQUALS_COPPER
            .replacen("(size 1.2 1.75)", &format!("(size {size} 1.75)"), 1)
            .replacen("(drill 1.2)", &format!("(drill {drill})"), 1);
        assert_ne!(board, ROUND_DRILL_EQUALS_COPPER);
        export_dsn(Path::new("board.kicad_pcb"), &board, &rules())
    };
    let error = board("1.2004", "1.2004").unwrap_err().to_string();
    assert!(
        error.contains("pad J1-1 drill 1200.4 um is not smaller than its copper size"),
        "{error}"
    );
    board("1.2004", "1.2001").unwrap();
}

/// The copper's offset moves it off the hole, and the router sees the copper alone: a
/// hole that the offset copper no longer covers on an axis is refused, round or slot.
#[test]
fn an_offset_that_leaves_the_hole_outside_its_copper_is_refused() {
    for (board, refusal) in [
        (
            OFFSET_LEAVES_HOLE_X,
            "pad J1-1 drill 750 um with its copper offset 300 x 0 um does not lie inside its copper",
        ),
        (
            OFFSET_LEAVES_HOLE_Y,
            "pad J1-1 slot 600 x 1000 um with its copper offset 0 x 400 um does not lie inside its copper",
        ),
        // The hole is inside the circle's bounding box but not the circle.
        (
            OFFSET_LEAVES_HOLE_CIRCLE,
            "pad J1-1 drill 600 um with its copper offset 450 x 450 um does not lie inside its copper",
        ),
        (
            OFFSET_LEAVES_SLOT_CIRCLE,
            "pad J1-1 slot 400 x 1200 um with its copper offset 500 x 0 um does not lie inside its copper",
        ),
    ] {
        let error = export_dsn(Path::new("board.kicad_pcb"), board, &rules())
            .unwrap_err()
            .to_string();
        assert!(error.contains(refusal), "{error}");
    }
}

/// A hole is judged against its copper's shape, not its bounding box: each case below is
/// inside the box on both axes. A circle, an oval and a rounded rectangle, with a round
/// drill or a slot, offset on both axes or across the slot, one case inside and one not.
#[test]
fn a_hole_is_judged_against_the_shape_of_its_copper() {
    use PadShape::{Circle, Oval, RoundRect};
    // (shape, size um, corner radius um, drill um, offset nm, inside)
    type Case = (
        PadShape,
        (i64, i64),
        Option<i64>,
        (i64, i64),
        (i64, i64),
        bool,
    );
    let cases: [Case; 10] = [
        (
            Circle,
            (1600, 1600),
            None,
            (600, 600),
            (340_000, 340_000),
            true,
        ),
        (
            Circle,
            (1600, 1600),
            None,
            (600, 600),
            (450_000, 450_000),
            false,
        ),
        // The slot's end, not its middle, leaves the circle.
        (Circle, (1600, 1600), None, (400, 1200), (500_000, 0), false),
        (Circle, (1600, 1600), None, (400, 1200), (400_000, 0), true),
        // The same slot turned along x.
        (Circle, (1600, 1600), None, (1200, 400), (0, 500_000), false),
        (
            Oval,
            (2000, 1000),
            None,
            (400, 400),
            (700_000, 250_000),
            false,
        ),
        (
            Oval,
            (2000, 1000),
            None,
            (400, 400),
            (600_000, 250_000),
            true,
        ),
        (
            RoundRect,
            (1400, 1400),
            Some(350),
            (500, 500),
            (430_000, 430_000),
            false,
        ),
        (
            RoundRect,
            (1400, 1400),
            Some(350),
            (500, 500),
            (400_000, 400_000),
            true,
        ),
        // The offset's sign does not matter.
        (
            RoundRect,
            (1400, 1400),
            Some(350),
            (500, 500),
            (-430_000, 430_000),
            false,
        ),
    ];
    let nm = |(x, y): (i64, i64)| (x * 1_000, y * 1_000);
    for (shape, size, radius, drill, offset, inside) in cases {
        let (size, drill) = (nm(size), nm(drill));
        // The bounding box of the copper holds the hole in every case.
        assert!(
            hole_inside_copper(PadShape::Rect, size, None, drill, offset),
            "{shape:?} {offset:?}: the box test refuses it"
        );
        assert_eq!(
            hole_inside_copper(shape, size, radius.map(|r| r * 1_000), drill, offset),
            inside,
            "{shape:?} {size:?} drill {drill:?} offset {offset:?}"
        );
    }
}

/// The import reads the live board with the same pad read, so `apply_specctra_ses` can
/// check a session against a board with slotted pads.
#[test]
fn the_live_board_read_takes_slotted_pads() {
    let live = board_pin_identities(SLOTTED_PADS).unwrap();
    let pins = live
        .values()
        .flat_map(|footprint| &footprint.pins)
        .map(|pin| (pin.dsn_pin.clone(), pin.net.clone()))
        .collect::<BTreeMap<_, _>>();
    for (pin, net) in [
        ("J1-1", "VCC"),
        ("J1-2", "GND"),
        ("J2-1", "VCC"),
        ("J2-2", "GND"),
    ] {
        assert_eq!(pins[pin].as_deref(), Some(net), "{pins:?}");
    }
}

/// A USB-C receptacle of KiCad's stock library on a placement board (the case the issue
/// gives): J1's four shell legs share the number `SH`, are on the paste layer too and have
/// oval drills of `0.6 x 1.7` and `0.6 x 1.4` mm, and two non-plated holes of `0.65` mm.
/// No pad of the board is on a net, so it cannot be exported; the board read, which refused
/// the oval drills, takes it.
const USB_C: &str = include_str!(
    "../../../copperpour-sexp/tests/fixtures/placement/edge_mounted_kicad10.kicad_pcb"
);

#[test]
fn a_stock_receptacle_with_slotted_legs_is_read() {
    let live = board_pin_identities(USB_C).unwrap();
    let j1 = live.values().find(|footprint| {
        footprint
            .pins
            .iter()
            .filter(|pin| pin.pad_number == "SH")
            .count()
            == 4
    });
    let j1 = j1.expect("a footprint with four shell legs");
    assert_eq!(j1.holes.len(), 2);
}

/// Offsets on both attributes, built in `pcbnew` (see its README): J1 and J2 are
/// through-hole connectors (J2 turned 30 degrees), J3 has surface-mount pads, and J4
/// is on the bottom. Each pad's copper is shifted off its hole, as KiCad files it in the
/// drill, and KiCad names a padstack by the shift.
const PAD_OFFSETS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_pad_offsets.kicad_pcb");
const PAD_OFFSETS_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pad_offsets.native-kicad-10.dsn"
);

/// The pins of the offsets board whose copper is not a rounded rectangle, compared with
/// KiCad's DSN pin by pin. A rounded rectangle's polygon is not KiCad's point for point.
const PLAIN_OFFSET_PINS: [(&str, &str); 8] = [
    ("J1", "1"),
    ("J1", "2"),
    ("J2", "1"),
    ("J3", "1"),
    ("J3", "2"),
    ("J3", "3"),
    ("J4", "1"),
    ("J4", "2"),
];

/// A pad's copper offset is the copper KiCad's own exporter writes: moved off the hole
/// by the offset in the pad's own frame, on a bottom footprint too, with each pad's
/// drill on its pin.
#[test]
fn offset_pads_export_the_copper_kicad_writes() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), PAD_OFFSETS, &rules()).unwrap();
    for (reference, number) in PLAIN_OFFSET_PINS {
        assert_eq!(
            pin_copper(&bundle.dsn, reference, number),
            pin_copper(PAD_OFFSETS_NATIVE, reference, number),
            "{reference}-{number}"
        );
    }
    for (reference, number, copper) in [
        (
            "J1",
            "1",
            "(shape (rect F.Cu -400 -725 800 1025)) (shape (rect B.Cu -400 -725 800 1025)) (attach off)",
        ),
        (
            "J2",
            "1",
            "(shape (circle F.Cu 1600 300 -100)) (shape (circle B.Cu 1600 300 -100)) (attach off)",
        ),
        (
            "J3",
            "2",
            "(shape (rect F.Cu -350 -550 850 250)) (attach off)",
        ),
        (
            "J4",
            "1",
            "(shape (rect F.Cu -450 -1075 750 675)) (shape (rect B.Cu -450 -1075 750 675)) (attach off)",
        ),
    ] {
        assert_eq!(
            pin_copper(&bundle.dsn, reference, number),
            copper,
            "{reference}-{number}"
        );
    }
    // A rounded rectangle's polygon traces the shape the manifest names, moved by the
    // offset, and not the same shape unmoved.
    let rust = dsn_identity(&parse_dsn_sexp(&bundle.dsn).unwrap()).unwrap();
    let manifest: Manifest = serde_json::from_str(&bundle.manifest).unwrap();
    for pin in ["J2-2", "J3-4"] {
        let name = pin_padstack_name(&manifest, pin);
        let model = manifest
            .padstacks
            .iter()
            .find(|padstack| padstack.name == name)
            .unwrap();
        assert!(
            model.offset_x_nm.is_some() && model.offset_y_nm.is_some(),
            "{pin}"
        );
        let shapes = &rust.padstacks[&name];
        assert!(polygons_trace_roundrect(shapes, model), "{pin}: {shapes:?}");
        let unmoved = ManifestPadstack {
            name: String::new(),
            purpose: model.purpose.clone(),
            shape: model.shape,
            layers: model.layers.clone(),
            size_x_um: model.size_x_um,
            size_y_um: model.size_y_um,
            corner_radius_um: model.corner_radius_um,
            offset_x_nm: None,
            offset_y_nm: None,
            drill_um: None,
            size_nm: None,
            drill_nm: None,
        };
        assert!(!polygons_trace_roundrect(shapes, &unmoved), "{pin}");
    }
    let drills = pin_drills(&bundle.manifest);
    for (pin, drill) in [
        ("J1-1", Some(500)),
        ("J1-2", Some(600)),
        ("J2-1", Some(600)),
        ("J2-2", Some(500)),
        ("J3-1", None),
        ("J4-1", Some(500)),
        ("J4-2", None),
    ] {
        assert_eq!(drills[pin], drill, "{pin}: {drills:?}");
    }
}

/// A pad's copper plus its offset prints as KiCad prints it, six significant figures, and
/// not as the 17 digits of a double sum: on the board and on the board with the offsets of
/// a rectangle and two rounded rectangles moved off whole micrometres.
#[test]
fn offset_pads_export_coordinates_of_at_most_six_significant_figures() {
    let fractional = PAD_OFFSETS
        .replacen("(offset 0.2 -0.15)", "(offset 0.200123 -0.150123)", 1)
        .replacen("(offset 0.1 -0.2)", "(offset 0.100123 -0.200123)", 1)
        .replacen("(offset 0.2 0.2)", "(offset 0.200123 0.200123)", 1);
    assert!(
        [
            "0.200123 -0.150123",
            "0.100123 -0.200123",
            "0.200123 0.200123"
        ]
        .iter()
        .all(|offset| fractional.contains(offset)),
        "an offset was not replaced"
    );
    let figures = |token: &str| {
        let mantissa = token.split(['e', 'E']).next().unwrap();
        mantissa
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>()
            .trim_matches('0')
            .len()
    };
    for source in [PAD_OFFSETS, fractional.as_str()] {
        let bundle = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
        let mut numbers = 0;
        for token in bundle
            .dsn
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"'))
            .filter(|token| token.parse::<f64>().is_ok())
        {
            numbers += 1;
            assert!(figures(token) <= 6, "{token}");
        }
        assert!(numbers > 100, "{numbers} numbers read");
    }
}

/// Padstacks that differ only by the offset are distinct, with the offset in the
/// manifest in the DSN's axes: a bottom footprint's y is not negated.
#[test]
fn offset_pads_differing_only_by_offset_keep_their_own_padstacks() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), PAD_OFFSETS, &rules()).unwrap();
    let manifest: Manifest = serde_json::from_str(&bundle.manifest).unwrap();
    let offset = |pin: &str| {
        let name = pin_padstack_name(&manifest, pin);
        let padstack = manifest
            .padstacks
            .iter()
            .find(|padstack| padstack.name == name)
            .unwrap();
        (padstack.offset_x_nm, padstack.offset_y_nm)
    };
    assert_eq!(offset("J1-1"), (Some(200_000), Some(150_000)));
    assert_eq!(offset("J2-1"), (Some(300_000), Some(-100_000)));
    assert_eq!(offset("J4-1"), (Some(150_000), Some(-200_000)));
    assert_eq!(offset("J3-1"), (Some(100_000), Some(200_000)));
    // Through-hole pads of one copper size and different offsets are not merged.
    assert_ne!(
        pin_padstack_name(&manifest, "J1-1"),
        pin_padstack_name(&manifest, "J4-1")
    );
}

/// The padstack a manifest gives a pad, by `<reference>-<number>`.
fn pin_padstack_name(manifest: &Manifest, pin: &str) -> String {
    manifest
        .components
        .iter()
        .flat_map(|component| {
            component.pads.iter().map(|pad| {
                (
                    format!("{}-{}", component.reference, pad.pad_number),
                    pad.padstack_name.clone(),
                )
            })
        })
        .find_map(|(name, padstack)| (name == pin).then_some(padstack))
        .unwrap()
}

/// KiCad's DSN of the offsets board is adopted, round, rectangle, oval and rounded
/// rectangle alike, and the manifest keeps each offset under KiCad's padstack name.
#[test]
fn a_native_dsn_of_offset_pads_is_adopted() {
    let adopted = prepare_export(
        Path::new("board.kicad_pcb"),
        PAD_OFFSETS,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(PAD_OFFSETS_NATIVE.to_string()))
    .unwrap();
    assert_eq!(adopted.dsn, PAD_OFFSETS_NATIVE);
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let offsets = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "pad")
        .map(|padstack| {
            (
                padstack.name.as_str(),
                (padstack.offset_x_nm, padstack.offset_y_nm),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for (name, offset) in [
        (
            "Rect[A][200.000000,150.000000]Pad_1200.000000x1750.000000_um",
            (Some(200_000), Some(150_000)),
        ),
        (
            "Rect[A][150.000000,-200.000000]Pad_1200.000000x1750.000000_um",
            (Some(150_000), Some(-200_000)),
        ),
        (
            "Round[A][300.000000,-100.000000]Pad_1600.000000_um",
            (Some(300_000), Some(-100_000)),
        ),
        (
            "RoundRect[A][100.000000,200.000000]Pad_1400.000000x1400.000000_351.332000_um_0.000000_0",
            (Some(100_000), Some(200_000)),
        ),
        ("Rect[T]Pad_600.000000x500.000000_um", (None, None)),
    ] {
        assert_eq!(offsets[name], offset, "{name}: {offsets:?}");
    }
}

/// A native DSN whose copper lacks the offset the board carries is not the board's
/// copper, whatever shape it is: it is refused, not adopted.
#[test]
fn a_native_dsn_that_drops_a_pad_offset_is_refused() {
    for (label, from, to) in [
        (
            "circle",
            "(shape (circle F.Cu 1600 300 -100))\n      (shape (circle B.Cu 1600 300 -100))",
            "(shape (circle F.Cu 1600))\n      (shape (circle B.Cu 1600))",
        ),
        (
            "circle centre",
            "(circle F.Cu 1600 300 -100)",
            "(circle F.Cu 1600 300 -101)",
        ),
        (
            "rectangle",
            "(rect F.Cu -400 -725 800 1025)",
            "(rect F.Cu -600 -875 600 875)",
        ),
        (
            "oval",
            "(path F.Cu 1200  -150 -475  -150 75)",
            "(path F.Cu 1200  0 -275  0 275)",
        ),
    ] {
        let edited = PAD_OFFSETS_NATIVE.replacen(from, to, 1);
        assert_ne!(edited, PAD_OFFSETS_NATIVE, "{label}: nothing to edit");
        let error = prepare_export(
            Path::new("board.kicad_pcb"),
            PAD_OFFSETS,
            &native_fixture_rules(),
        )
        .and_then(|snapshot| snapshot.adopt_native(edited))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("native DSN changed pad geometry for component"),
            "{label}: {error}"
        );
    }
}

/// A rectangle whose offset is not a whole number of micrometres, built in `pcbnew`: its
/// pad 1's offset is `0.2005 -0.15` mm, so KiCad's DSN has corners on half micrometres.
const OFFSET_RECT_FRACTION: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_offset_rect_fraction.kicad_pcb");
const OFFSET_RECT_FRACTION_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_offset_rect_fraction.native-kicad-10.dsn"
);

/// An offset of half a micrometre puts a rectangle's corners on a half micrometre, as an
/// odd side does (#1592): the Rust writer writes the copper KiCad writes, and native
/// adoption compares the corners KiCad prints, `-399.5 -725 800.5 1025`.
#[test]
fn a_native_rectangle_offset_of_a_fraction_of_a_micrometre_is_adopted() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), OFFSET_RECT_FRACTION, &rules()).unwrap();
    assert_eq!(
        pin_copper(&bundle.dsn, "J1", "1"),
        pin_copper(OFFSET_RECT_FRACTION_NATIVE, "J1", "1")
    );
    assert!(OFFSET_RECT_FRACTION_NATIVE.contains("(rect F.Cu -399.5 -725 800.5 1025)"));
    let adopted = prepare_export(
        Path::new("board.kicad_pcb"),
        OFFSET_RECT_FRACTION,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(OFFSET_RECT_FRACTION_NATIVE.to_string()))
    .unwrap();
    assert_eq!(adopted.dsn, OFFSET_RECT_FRACTION_NATIVE);
}

/// Offsets that adoption reads as KiCad prints them, built in `pcbnew`: J1's pad 1 is a
/// `1.6` mm circle with a round `0.6` mm drill whose copper is shifted `0.34` mm on each
/// axis, which leaves the hole 19 um from the edge; pad 2 an oval shifted `0.1472 -0.047218`
/// mm, whose spine's end, -275 + 47.218 um, is not the double nearest -227.782 and which
/// KiCad prints to six figures; pad 3 a square with a one-number oval drill.
const OFFSET_CASES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_offset_cases.kicad_pcb");
const OFFSET_CASES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_offset_cases.native-kicad-10.dsn"
);

/// The three pads are written as KiCad writes them, the circle inside its bounding box
/// and inside the circle too, the one-number oval drill as a round hole.
#[test]
fn offset_cases_export_the_copper_kicad_writes() {
    let bundle = export_dsn(Path::new("board.kicad_pcb"), OFFSET_CASES, &rules()).unwrap();
    for number in ["1", "2", "3"] {
        assert_eq!(
            pin_copper(&bundle.dsn, "J1", number),
            pin_copper(OFFSET_CASES_NATIVE, "J1", number),
            "J1-{number}"
        );
    }
    let drills = pin_drills(&bundle.manifest);
    for (pin, drill) in [("J1-1", 600), ("J1-2", 500), ("J1-3", 800)] {
        assert_eq!(drills[pin], Some(drill), "{pin}: {drills:?}");
    }
    // The writer prints the oval's spine to six figures as KiCad does, where the sum in
    // floating point, -275 + 47.218, is -227.78199999999998.
    let flat = bundle.dsn.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("(path F.Cu 1200 147.2 -227.782 147.2 322.218)"),
        "{flat}"
    );
}

/// An offset that is not a whole micrometre is printed to six figures by KiCad, and
/// adoption reads the same number: the oval's spine ends at -227.782 and 322.218, and its
/// first end is -227.78199999999998 as a double.
#[test]
fn a_native_dsn_of_offsets_printed_to_six_figures_is_adopted() {
    let adopted = prepare_export(
        Path::new("board.kicad_pcb"),
        OFFSET_CASES,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(OFFSET_CASES_NATIVE.to_string()))
    .unwrap();
    assert_eq!(adopted.dsn, OFFSET_CASES_NATIVE);
    assert!(OFFSET_CASES_NATIVE.contains("(path F.Cu 1200  147.2 -227.782  147.2 322.218)"));
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let offsets = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "pad")
        .map(|padstack| {
            (
                padstack.name.as_str(),
                (padstack.offset_x_nm, padstack.offset_y_nm),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for (name, offset) in [
        (
            "Round[A][340.000000,-340.000000]Pad_1600.000000_um",
            (Some(340_000), Some(-340_000)),
        ),
        (
            "Oval[A][147.200000,47.218000]Pad_1200.000000x1750.000000_um",
            (Some(147_200), Some(47_218)),
        ),
        (
            "Rect[A][200.000000,-100.000000]Pad_1400.000000x1400.000000_um",
            (Some(200_000), Some(-100_000)),
        ),
    ] {
        assert_eq!(offsets[name], offset, "{name}: {offsets:?}");
    }
}

/// The live board names an offset board's pads as the export does.
#[test]
fn the_live_board_read_takes_offset_pads() {
    let live = board_pin_identities(PAD_OFFSETS).unwrap();
    let pins = live
        .values()
        .flat_map(|footprint| &footprint.pins)
        .map(|pin| (pin.dsn_pin.clone(), pin.net.clone()))
        .collect::<BTreeMap<_, _>>();
    for (pin, net) in [("J1-1", "VCC"), ("J1-2", "GND"), ("J4-1", "VCC")] {
        assert_eq!(pins[pin].as_deref(), Some(net), "{pins:?}");
    }
}

/// Three footprints of non-plated holes, built in `pcbnew` (see its README): H1, turned 90
/// degrees, has a round hole, a `2 x 1` mm slot on no copper layer and a `1 x 2` mm slot
/// on both; H2 is on the bottom with a `0.8 x 1.6` mm slot on no copper layer and a
/// `1.6 x 0.8` mm slot on both; H3 has a round hole with an oval drill of equal sides.
/// KiCad gives a non-plated pad no number.
const SLOTTED_HOLES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slotted_holes.kicad_pcb");
const SLOTTED_HOLES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_slotted_holes.native-kicad-10.dsn"
);

/// The keep-out paths of an image written by the Rust export, each as its width and
/// two end points, sorted by end point.
fn keepout_paths(dsn: &str, image: &str) -> Vec<(f64, [f64; 4])> {
    let flat = image_body(dsn, image)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut paths = flat
        .split("(keepout \"\" (path signal ")
        .skip(1)
        .map(|rest| {
            let numbers = rest
                .split(')')
                .next()
                .unwrap()
                .split_whitespace()
                .map(|number| number.parse::<f64>().unwrap())
                .collect::<Vec<_>>();
            let (a, b) = ((numbers[1], numbers[2]), (numbers[3], numbers[4]));
            let ends = if a <= b {
                [a.0, a.1, b.0, b.1]
            } else {
                [b.0, b.1, a.0, a.1]
            };
            (numbers[0], ends)
        })
        .collect::<Vec<_>>();
    paths.sort_by(|left, right| left.partial_cmp(right).unwrap());
    paths
}

/// Where KiCad's own DSN puts the spine of a slot that has copper (it writes it as
/// a pin, `@1` with no number) in its image: the padstack's path, turned by the pin's
/// `(rotate ...)` and moved to the pin. Width, then the two end points.
fn kicad_slot_spine(dsn: &str, image: &str) -> (f64, [f64; 4]) {
    let image_at = dsn.find(&format!("(image {image}\n")).unwrap();
    let block = &dsn[image_at..image_at + dsn[image_at..].find("\n    )").unwrap()];
    let line = block.lines().find(|line| line.contains(" @1 ")).unwrap();
    let words = line
        .trim()
        .strip_prefix("(pin ")
        .unwrap()
        .trim_end_matches(')')
        .split_whitespace()
        .collect::<Vec<_>>();
    let padstack = words[0];
    let mut at = 1;
    let mut degrees = 0.0;
    if words[1] == "(rotate" {
        degrees = words[2].trim_end_matches(')').parse::<f64>().unwrap();
        at = 3;
    }
    let (px, py) = (
        words[at + 1].parse::<f64>().unwrap(),
        words[at + 2].parse::<f64>().unwrap(),
    );
    let shape = padstack_block(dsn, padstack)
        .lines()
        .find_map(|line| line.trim().strip_prefix("(shape (path F.Cu "))
        .unwrap();
    let numbers = shape
        .trim_end_matches(')')
        .split_whitespace()
        .map(|number| number.parse::<f64>().unwrap())
        .collect::<Vec<_>>();
    let (sin, cos) = degrees.to_radians().sin_cos();
    let turn = |x: f64, y: f64| (px + x * cos - y * sin, py + x * sin + y * cos);
    let (a, b) = (turn(numbers[1], numbers[2]), turn(numbers[3], numbers[4]));
    let ends = if a <= b {
        [a.0, a.1, b.0, b.1]
    } else {
        [b.0, b.1, a.0, a.1]
    };
    (numbers[0], ends)
}

/// A non-plated slot is a keep-out of its oval in the image, a path as wide as the
/// drill's shorter side plus twice the board's hole clearance (0.25 mm) along the
/// slot's spine, where the round hole stays a circle. KiCad writes no keep-out for a
/// slot, so the copper slots' paths are checked against KiCad's own pin and padstack
/// of the same slot, and the others against their position and turn.
#[test]
fn non_plated_slots_export_as_path_keepouts() {
    let export = export_dsn(Path::new("board.kicad_pcb"), SLOTTED_HOLES, &rules()).unwrap();
    let h1 = image_body(&export.dsn, "copperpour_image_H1");
    assert_eq!(h1.matches("(pin ").count(), 0, "{h1}");
    assert!(h1.contains("(circle signal 1500 0 0)"), "{h1}");
    let close = |left: [f64; 4], right: [f64; 4]| {
        left.iter().zip(right).all(|(a, b)| (a - b).abs() <= 0.25)
    };
    let paths = keepout_paths(&export.dsn, "copperpour_image_H1");
    assert_eq!(paths.len(), 2, "{h1}");
    // The slot on no copper layer, 2 x 1 mm at (4, 0) with no turn: along x.
    assert_eq!(paths[0].0, 1500.0, "{h1}");
    assert!(close(paths[0].1, [3500.0, 0.0, 4500.0, 0.0]), "{paths:?}");
    // The copper slot, 1 x 2 mm at (8, 0) turned 20 degrees: KiCad's own spine.
    let (width, spine) = kicad_slot_spine(SLOTTED_HOLES_NATIVE, "Slots:HOLES_A");
    assert_eq!(paths[1].0, width + 500.0, "{h1}");
    assert!(close(paths[1].1, spine), "{paths:?} against {spine:?}");

    let paths = keepout_paths(&export.dsn, "copperpour_image_H2");
    assert_eq!(paths.len(), 2, "{paths:?}");
    // The slot on no copper layer, 0.8 x 1.6 mm at (0, 0) with no turn: along y.
    assert_eq!(paths[0].0, 1300.0);
    assert!(close(paths[0].1, [0.0, -400.0, 0.0, 400.0]), "{paths:?}");
    // The copper slot on the bottom, 1.6 x 0.8 mm at (4, 0) turned 15 degrees.
    let (width, spine) = kicad_slot_spine(SLOTTED_HOLES_NATIVE, "Slots:HOLES_B");
    assert_eq!(paths[1].0, width + 500.0);
    assert!(close(paths[1].1, spine), "{paths:?} against {spine:?}");
}

/// The manifest records each slot as its shorter side and its length, a round hole as
/// its diameter alone, and the live board reads the same.
#[test]
fn non_plated_slots_are_recorded_in_the_manifest_and_the_live_board() {
    let export = export_dsn(Path::new("board.kicad_pcb"), SLOTTED_HOLES, &rules()).unwrap();
    let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
    let drills = |reference: &str| {
        let mut drills = manifest
            .components
            .iter()
            .find(|component| component.reference == reference)
            .unwrap()
            .holes
            .iter()
            .map(|hole| (hole.drill_um, hole.drill_length_um))
            .collect::<Vec<_>>();
        drills.sort();
        drills
    };
    assert_eq!(
        drills("H1"),
        [(1000, None), (1000, Some(2000)), (1000, Some(2000))]
    );
    assert_eq!(drills("H2"), [(800, Some(1600)), (800, Some(1600))]);
    // H3's drill is oval with equal sides, so it is a round hole.
    assert_eq!(drills("H3"), [(1200, None)]);
    let live = board_pin_identities(SLOTTED_HOLES).unwrap();
    let mut live_lengths = live
        .values()
        .flat_map(|footprint| &footprint.holes)
        .map(|hole| hole.drill_length_um)
        .collect::<Vec<_>>();
    live_lengths.sort();
    assert_eq!(
        live_lengths,
        [None, None, Some(1600), Some(1600), Some(2000), Some(2000)]
    );
}

/// KiCad's DSN of the board has the two round holes' circles on each layer and nothing for
/// a slot. Adoption does not read the keep-outs KiCad writes for holes, which cover a slot
/// only when it is a circular pad's longer side across x, so it refuses the board rather
/// than hand the router free slots.
#[test]
fn a_native_dsn_of_non_plated_slots_is_not_adopted() {
    let flat = SLOTTED_HOLES_NATIVE
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(flat.matches("(keepout \"\" (circle").count(), 4);
    assert_eq!(flat.matches("(keepout \"\" (path").count(), 0);
    let error = prepare_export(
        Path::new("board.kicad_pcb"),
        SLOTTED_HOLES,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(SLOTTED_HOLES_NATIVE.to_string()))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(
            "KiCad's native DSN has no keep-out for the non-plated slot of H1; export it with the Rust writer"
        ),
        "{error}"
    );
}

/// A non-plated slot with a copper pad larger than its hole, built in `pcbnew`: a `1 x 2`
/// mm oval hole under a `1.4 x 2.4` mm pad.
const SLOT_COPPER_AROUND: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slot_copper_around.kicad_pcb");

/// A round non-plated hole of `1.7` mm under a `1.7 x 2.2` mm oval pad on the copper
/// layers, built in `pcbnew`: copper beyond the hole along y only.
const HOLE_COPPER_ONE_AXIS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_hole_copper_one_axis.kicad_pcb");

/// An oval drill of equal sides is a round hole (H3 of the board, written `(drill oval
/// 1.2)`), and a slot with copper around it is refused as a round hole is.
#[test]
fn a_one_number_oval_hole_is_round_and_a_slot_with_copper_around_it_is_refused() {
    assert!(SLOTTED_HOLES.contains("(drill oval 1.2)"));
    let export = export_dsn(Path::new("board.kicad_pcb"), SLOTTED_HOLES, &rules()).unwrap();
    let h3 = image_body(&export.dsn, "copperpour_image_H3");
    assert!(h3.contains("(circle signal 1700 0 0)"), "{h3}");
    assert_eq!(keepout_paths(&export.dsn, "copperpour_image_H3"), []);
    // KiCad's own DSN writes the same circle: the drill plus twice the hole clearance.
    assert!(SLOTTED_HOLES_NATIVE.contains("(keepout \"\" (circle F.Cu 1700))"));
    let error = export_dsn(Path::new("board.kicad_pcb"), SLOT_COPPER_AROUND, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("has copper around its hole"), "{error}");
}

const CUSTOM_OFFSET_LEAVES_HOLE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_offset_leaves_hole.kicad_pcb"
);

/// A custom pad with a circular anchor is judged as a circle: a `1.6` mm anchor with a round
/// `0.6` mm drill and its copper shifted `0.45` mm on each axis is inside the anchor's box
/// and leaves the circle by 136 um.
#[test]
fn a_custom_pad_with_a_circular_anchor_is_judged_as_a_circle() {
    let error = prepare_export(
        Path::new("board.kicad_pcb"),
        CUSTOM_OFFSET_LEAVES_HOLE,
        &native_fixture_rules(),
    )
    .err()
    .expect("a refusal")
    .to_string();
    assert!(
        error.contains(
            "pad J1-1 drill 600 um with its copper offset 450 x 450 um does not lie inside its copper"
        ),
        "{error}"
    );
}

const SLOT_TURNS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_slot_turns.kicad_pcb");

/// A slot's direction is its long side's, from 0 up to 180 degrees, in the image as a
/// pin's `rotate` is (counter-clockwise from +X): the pad's own turn, 90 more where the drill
/// is longer in y, and the mirror image on the bottom. Each slot of the two boards holds the
/// value below, in the manifest and on the live board. Both have a slot turned 200 degrees,
/// on the top and on the bottom, which is 20 and 110 degrees.
#[test]
fn a_slots_direction_is_recorded_from_0_to_180_degrees() {
    let manifest_slots = |source: &str| {
        let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
        let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
        let mut slots = manifest
            .components
            .iter()
            .flat_map(|component| {
                component.holes.iter().filter_map(|hole| {
                    Some((
                        component.reference.clone(),
                        hole.drill_length_um?,
                        (hole.drill_direction_degrees? * 1_000.0).round() as i64,
                    ))
                })
            })
            .collect::<Vec<_>>();
        slots.sort();
        slots
    };
    let live_slots = |source: &str| {
        // The live board is keyed by KIID, which the manifest ties to a reference.
        let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
        let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
        let references = manifest
            .components
            .iter()
            .map(|component| (component.kiid.clone(), component.reference.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut slots = board_pin_identities(source)
            .unwrap()
            .into_iter()
            .flat_map(|(kiid, footprint)| {
                let reference = references[&kiid].clone();
                footprint.holes.into_iter().filter_map(move |hole| {
                    Some((
                        reference.clone(),
                        hole.drill_length_um?,
                        hole.drill_direction_mdeg?,
                    ))
                })
            })
            .collect::<Vec<_>>();
        slots.sort();
        slots
    };
    let holes = [
        ("H1".to_string(), 2000, 0),
        ("H1".to_string(), 2000, 110_000),
        ("H2".to_string(), 1600, 15_000),
        ("H2".to_string(), 1600, 90_000),
    ];
    let turns = [
        ("H1".to_string(), 1400, 20_000),
        ("H2".to_string(), 1400, 110_000),
    ];
    assert_eq!(manifest_slots(SLOTTED_HOLES), holes);
    assert_eq!(live_slots(SLOTTED_HOLES), holes);
    assert_eq!(manifest_slots(SLOT_TURNS), turns);
    assert_eq!(live_slots(SLOT_TURNS), turns);
}

/// KiCad's DSN of the stock JST PH carries its courtyard as an
/// `(outline (polygon ...))`, which `validate_dsn_syntax` accepts (#98),
/// so the oval padstacks map to KiCad's own names without stripping
/// courtyards.
#[test]
fn native_oval_padstacks_map_to_kicads_names() {
    let baseline = export_dsn(
        Path::new("board.kicad_pcb"),
        OVAL_PADS,
        &native_fixture_rules(),
    )
    .unwrap();
    let adopted = adopt_native_dsn(baseline, OVAL_PADS_NATIVE.to_string()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let names = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|padstack| padstack["shape"] == "oval")
        .map(|padstack| padstack["name"].as_str().unwrap().to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        names,
        BTreeSet::from([
            "Oval[A]Pad_1200.000000x1750.000000_um".to_string(),
            "Oval[T]Pad_600.000000x900.000000_um".to_string(),
            "Oval[T]Pad_700.000000x700.000000_um".to_string(),
            "Oval[T]Pad_900.000000x600.000000_um".to_string(),
        ])
    );
}

/// An oval whose sides differ by an odd number of micrometres has its
/// spine's ends on a half micrometre, in KiCad's DSN as in Copperpour's,
/// and the two still match.
#[test]
fn a_half_micrometre_oval_spine_matches_kicads() {
    let odd = OVAL_PADS.replacen("(size 0.6 0.9)", "(size 0.6 0.901)", 1);
    assert_ne!(odd, OVAL_PADS);
    let baseline = export_dsn(Path::new("board.kicad_pcb"), &odd, &native_fixture_rules()).unwrap();
    assert!(
        baseline.dsn.contains("(path F.Cu 600 0 -150.5 0 150.5)"),
        "{}",
        baseline.dsn
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_oval_pads_odd.native-kicad-10.dsn"
    )
    .to_string();
    assert!(native.contains("(path F.Cu 600  0 -150.5  0 150.5)"));
    let adopted = adopt_native_dsn(baseline, native).unwrap();
    assert!(
        adopted
            .manifest
            .contains("Oval[T]Pad_600.000000x901.000000_um")
    );
}

/// Freerouting 2.3.0 routed the fixture's export, oval pads included, and
/// the strict import planner accepts its session: each oval pad has a
/// track of its net ending on its centre.
#[test]
fn freerouting_routes_to_oval_pads_and_the_planner_accepts_it() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_oval_pads.kicad_pcb");
    std::fs::write(&board, OVAL_PADS).unwrap();
    let bundle = export_dsn(&board, OVAL_PADS, &rules()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        OVAL_PADS,
        &bundle.manifest,
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_oval_pads.freerouting-2.3.0.ses"
        ),
    )
    .unwrap();
    let ends = |net: &str| {
        plan.tracks
            .iter()
            .filter(|track| track.net_name == net)
            .flat_map(|track| [(track.x1_mm, track.y1_mm), (track.x2_mm, track.y2_mm)])
            .collect::<Vec<_>>()
    };
    // J1 at (92, 60) turned 90 degrees puts its pad 2 at (92, 58).
    for (net, pad) in [
        ("GND", (92.0, 58.0)),
        ("VCC", (115.5, 60.0)),
        ("GND", (116.5, 60.0)),
        ("VCC", (123.5, 60.0)),
        ("GND", (124.5, 60.0)),
    ] {
        assert!(
            ends(net)
                .iter()
                .any(|end| (end.0 - pad.0).abs() < 1e-6 && (end.1 - pad.1).abs() < 1e-6),
            "no {net} track ends on the oval pad at {pad:?}: {:?}",
            ends(net)
        );
    }
}

/// KiCad's native DSN of the `MP` board as KiCad 10.0.8 exported it while
/// holding J1's `MP` pads in the other order: it names the pad at +1.8 mm
/// `MP`, and Copperpour's UUID order the one at -1.8 mm. Saved, that board is
/// the fixture's text (#386). See the fixture's README.
const DUPLICATE_MP_REORDERED_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10-reordered.dsn"
);
/// Freerouting 2.6.0's session for that native DSN.
const DUPLICATE_MP_REORDERED_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10-reordered.freerouting-2.6.0.ses"
);

/// The `MP` board written to a temporary directory, and its export with
/// KiCad's native DSN adopted.
fn adopt_duplicate_mp(
    source: &str,
    native: &str,
) -> (tempfile::TempDir, std::path::PathBuf, Result<ExportBundle>) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, source).unwrap();
    let adopted = prepare_export(&board, source, &native_fixture_rules())
        .and_then(|snapshot| snapshot.adopt_native(native.to_string()));
    (temp, board, adopted)
}

/// KiCad's exporter names a repeated pad number's pins in its in-memory pad
/// order, which the saved board does not record. Adoption matches each pin to
/// its pad by position, whichever order KiCad held them in, and keeps each
/// pin's pad UUID (#386).
#[test]
fn native_adoption_maps_repeated_pad_numbers_by_position() {
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp.native-kicad-10.dsn"
    );
    assert!(native.contains("MP -1800 -1875)") && native.contains("MP@1 1800 -1875)"));
    let (_temp, _board, same) = adopt_duplicate_mp(DUPLICATE_MP, native);
    let same = same.unwrap();
    assert_eq!(
        j1_pins(&same),
        j1_pins(&export_board(DUPLICATE_MP).unwrap())
    );
    let manifest: serde_json::Value = serde_json::from_str(&same.manifest).unwrap();
    assert!(manifest.get("dsn_pin_names").is_none(), "{manifest}");

    let reordered = DUPLICATE_MP_REORDERED_NATIVE;
    assert!(reordered.contains("MP 1800 -1875)") && reordered.contains("MP@1 -1800 -1875)"));
    let (_temp, board, adopted) = adopt_duplicate_mp(DUPLICATE_MP, reordered);
    let adopted = adopted.unwrap();
    assert_eq!(adopted.dsn, reordered);
    assert_eq!(
        j1_pins(&adopted),
        [
            pin(
                "1",
                "95236974-fb55-4796-a22a-73703cb8f5cf",
                "J1-1",
                Some("VCC")
            ),
            pin(
                "2",
                "3078e2f7-2337-4b75-95e4-f648e3e3ed38",
                "J1-2",
                Some("GND")
            ),
            pin("MP", MP_UUIDS[0], "J1-MP@1", Some("GND")),
            pin("MP", MP_UUIDS[1], "J1-MP", Some("GND")),
        ]
    );
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    assert_eq!(manifest["dsn_pin_names"], "kicad");
    let gnd = manifest["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|net| net["name"] == "GND")
        .unwrap();
    assert_eq!(
        gnd["pins"],
        serde_json::json!(["J1-2", "J1-MP", "J1-MP@1", "R1-2", "R2-1"])
    );

    // Freerouting's session for that DSN plans against the board.
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        DUPLICATE_MP,
        &adopted.manifest,
        DUPLICATE_MP_REORDERED_SES,
    )
    .unwrap();
    assert_eq!(plan.tracks.len(), 12);
    assert!(plan.vias.is_empty());
}

/// When a repeated number's pads are on different nets, each net lists its
/// pad under KiCad's name: here the pad at +1.8 mm, KiCad's `MP`, is on VCC
/// (#386). Both files are KiCad 10.0.8's; see the `MP` fixture's README.
#[test]
fn native_adoption_renames_repeated_pads_in_their_nets() {
    let (_temp, _board, adopted) = adopt_duplicate_mp(
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_split_nets.kicad_pcb"
        ),
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_split_nets.native-kicad-10-reordered.dsn"
        ),
    );
    let adopted = adopted.unwrap();
    assert_eq!(
        j1_pins(&adopted)[2..],
        [
            pin("MP", MP_UUIDS[0], "J1-MP@1", Some("GND")),
            pin("MP", MP_UUIDS[1], "J1-MP", Some("VCC")),
        ]
    );
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let pins = |name: &str| {
        manifest["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|net| net["name"] == name)
            .unwrap()["pins"]
            .clone()
    };
    assert_eq!(
        pins("VCC"),
        serde_json::json!(["J1-1", "J1-MP", "R1-1", "R2-2"])
    );
    assert_eq!(
        pins("GND"),
        serde_json::json!(["J1-2", "J1-MP@1", "R1-2", "R2-1"])
    );
}

/// Two pads of one number at one position cannot be told apart, and a native
/// pin of a repeated number that no pad sits under is not matched (#386).
#[test]
fn native_adoption_refuses_unmatched_repeated_pads() {
    // KiCad 10.0.8's board and DSN with both `MP` pads at -1.8 mm.
    let (_temp, _board, adopted) = adopt_duplicate_mp(
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.kicad_pcb"
        ),
        include_str!(
            "../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.native-kicad-10.dsn"
        ),
    );
    let error = format!("{:#}", adopted.unwrap_err());
    assert!(
        error.contains("cannot tell J1's pads 'MP' apart: two of them sit at (-1800, -1875) um"),
        "{error}"
    );

    let moved = DUPLICATE_MP_REORDERED_NATIVE.replace("MP 1800 -1875)", "MP 1700 -1875)");
    let (_temp, _board, adopted) = adopt_duplicate_mp(DUPLICATE_MP, &moved);
    let error = format!("{:#}", adopted.unwrap_err());
    assert!(
        error.contains("native DSN has no single pin 'MP' of J1 at (1800, -1875) um"),
        "{error}"
    );
}

/// A manifest that carries KiCad's names is checked by each pin's pad and by
/// each number's names together, and needs schema 8 (#386).
#[test]
fn kicad_pin_names_are_checked_against_the_live_board() {
    let (_temp, board, adopted) = adopt_duplicate_mp(DUPLICATE_MP, DUPLICATE_MP_REORDERED_NATIVE);
    let adopted: serde_json::Value = serde_json::from_str(&adopted.unwrap().manifest).unwrap();
    let plan = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut manifest = adopted.clone();
        edit(&mut manifest);
        crate::specctra_ses::parse_import_plan(
            &board,
            DUPLICATE_MP,
            &manifest.to_string(),
            DUPLICATE_MP_REORDERED_SES,
        )
        .map(|_| ())
        .map_err(|error| format!("{error:#}"))
    };
    assert_eq!(plan(&|_| {}), Ok(()));
    let error = plan(&|m| m["schema_version"] = 7.into()).unwrap_err();
    assert!(
        error.contains("KiCad's DSN pin names under schema 7, before 8"),
        "{error}"
    );
    for (dsn_pin, key, value) in [
        ("J1-MP@1", "dsn_pin", "J1-MP@2"),
        ("J1-MP", "pad_uuid", "00000000-0000-4000-8000-000000000000"),
        ("J1-MP", "net", "VCC"),
    ] {
        let error = plan(&|m| j1_manifest_pin(m, dsn_pin)[key] = value.into()).unwrap_err();
        assert!(
            error.contains("routing manifest pins of J1 do not match its pads on the live board"),
            "{dsn_pin} {key}: {error}"
        );
    }
}

/// J1's pin named `dsn_pin` in a manifest.
fn j1_manifest_pin<'a>(
    manifest: &'a mut serde_json::Value,
    dsn_pin: &str,
) -> &'a mut serde_json::Value {
    manifest["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|component| component["reference"] == "J1")
        .unwrap()["pads"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|pin| pin["dsn_pin"] == dsn_pin)
        .unwrap()
}

#[test]
fn deterministic_export_round_trips_through_specctra_parser() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let first = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let second = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();

    assert_eq!(first.dsn, second.dsn);
    assert_eq!(first.manifest, second.manifest);
    assert_eq!(first.component_count, 2);
    assert_eq!(first.pad_count, 4);
    assert_eq!(first.net_count, 2);
    assert!(first.dsn.contains("(pcb board.kicad_pcb"));
    assert!(first.dsn.contains("(boundary"));
    assert!(first.dsn.contains("(net GND"));
    assert!(first.dsn.contains("R1-1"));
    let manifest: serde_json::Value = serde_json::from_str(&first.manifest).unwrap();
    assert_eq!(manifest["components"][0]["reference"], "R1");
    assert_eq!(manifest["components"][0]["x_um"], 100_000);
    assert_eq!(manifest["components"][0]["y_um"], -50_000);
    assert_eq!(manifest["components"][0]["rotation_degrees"], 0.0);
    assert_eq!(manifest["components"][0]["side"], "front");
}

#[test]
fn freerouting_owned_dsn_corpus_parses() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/freerouting_issue269_minimal_v2_3_0.dsn"
    );
    let mut tokenizer = ListTokenizer::new(BufReader::new(Cursor::new(source.as_bytes())));
    dsn::DsnFile::read_dsn(&mut tokenizer)
        .expect("Freerouting v2.3.0 corpus fixture must remain parseable");
}

#[test]
fn native_kicad_dsn_rewrites_manifest_identifiers_without_changing_semantics() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors.native-kicad-10.dsn"
    );
    let baseline = native_baseline(source);
    let adopted = adopt_native_dsn(baseline, native.to_string()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();

    assert_eq!(adopted.dsn, native);
    assert_eq!(
        manifest["components"][0]["image_name"],
        "Resistor_SMD:R_0402"
    );
    assert_eq!(
        manifest["components"][0]["pads"][0]["padstack_name"],
        "Rect[T]Pad_600.000000x500.000000_um"
    );
    assert_eq!(manifest["nets"][0]["class_name"], "kicad_default");
    assert!(
        manifest["padstacks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|padstack| padstack["name"] == "Via[0-1]_600:300_um")
    );
}

/// Optional local parity check against the Freerouting engine. CI does not
/// install Java or Freerouting; maintainers can opt in with
/// `FREEROUTING_JAR=/path/to/freerouting.jar cargo test -p copperpour-routing
/// --features freerouting freerouting_accepts_exported_fixture -- --ignored`.
#[cfg(feature = "freerouting")]
#[test]
#[ignore = "requires Java and FREEROUTING_JAR"]
fn freerouting_accepts_exported_fixture() {
    let jar = std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR");
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let temp = tempfile::tempdir().expect("tempdir");
    let board_path = temp.path().join("board.kicad_pcb");
    let dsn_path = temp.path().join("board.dsn");
    let ses_path = temp.path().join("board.ses");
    std::fs::write(&board_path, source).expect("write board fixture");
    let export = export_dsn(&board_path, source, &rules()).unwrap();
    std::fs::write(&dsn_path, export.dsn).expect("write DSN");

    let _env = crate::java_runtime::JAVA_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let output = std::process::Command::new(crate::java_runtime::java_executable())
        .arg("-jar")
        .arg(jar)
        .arg("-de")
        .arg(&dsn_path)
        .arg("-do")
        .arg(&ses_path)
        .arg("-mp")
        .arg("2")
        .output()
        .expect("launch Freerouting");

    assert!(
        output.status.success(),
        "Freerouting refused generated DSN:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        std::fs::metadata(&ses_path)
            .map(|metadata| metadata.len() > 0)
            .unwrap_or(false),
        "Freerouting did not produce a non-empty SES"
    );
    let ses = std::fs::read_to_string(&ses_path).expect("read Freerouting SES");
    crate::specctra_ses::parse_import_plan(&board_path, source, &export.manifest, &ses)
        .expect("Freerouting SES must pass Copperpour's strict import planner");
}

/// Real-engine parity for KiCad 10's native exporter identifiers plus the
/// rewritten revision manifest consumed by the strict SES planner.
#[cfg(feature = "freerouting")]
#[test]
#[ignore = "requires Java and FREEROUTING_JAR"]
fn freerouting_round_trips_native_kicad_export() {
    let jar = std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR");
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors.native-kicad-10.dsn"
    );
    let temp = tempfile::tempdir().expect("tempdir");
    let board_path = temp.path().join("board.kicad_pcb");
    let dsn_path = temp.path().join("board.dsn");
    let ses_path = temp.path().join("board.ses");
    std::fs::write(&board_path, source).expect("write board fixture");
    let baseline = export_dsn(&board_path, source, &native_fixture_rules()).unwrap();
    let export = adopt_native_dsn(baseline, native.to_string()).unwrap();
    std::fs::write(&dsn_path, &export.dsn).expect("write native DSN");

    let _env = crate::java_runtime::JAVA_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let output = std::process::Command::new(crate::java_runtime::java_executable())
        .arg("-jar")
        .arg(jar)
        .arg("-de")
        .arg(&dsn_path)
        .arg("-do")
        .arg(&ses_path)
        .arg("-mp")
        .arg("2")
        .output()
        .expect("run Freerouting");
    assert!(
        output.status.success(),
        "Freerouting failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let ses = std::fs::read_to_string(&ses_path).expect("read SES");
    let plan = crate::specctra_ses::parse_import_plan(&board_path, source, &export.manifest, &ses)
        .expect("strict SES planner accepts native KiCad identifiers");
    assert!(!plan.tracks.is_empty() || !plan.vias.is_empty());
}

/// A zero value in a field that must be positive refuses the export: zero
/// is not greater than zero.
#[test]
fn zero_positive_rule_values_are_refused() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    for (field, label) in [
        ("track_width_mm", "track width"),
        ("via_diameter_mm", "via diameter"),
        ("via_drill_mm", "via drill"),
    ] {
        let mut rules = rules();
        // One field at a time: the check that reads it refuses.
        let rule = rules.get_mut("GND").unwrap();
        match field {
            "track_width_mm" => rule.track_width_mm = Some(0.0),
            "via_diameter_mm" => rule.via_diameter_mm = Some(0.0),
            _ => rule.via_drill_mm = Some(0.0),
        }
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("{label} must be greater than zero")),
            "{field}: {error}"
        );
    }
}

#[test]
fn malformed_snapshot_structure_stays_untyped() {
    let missing_layers =
        export_dsn(Path::new("board.kicad_pcb"), "(kicad_pcb)", &rules()).unwrap_err();
    assert!(!missing_layers.is::<ExportRefusal>(), "{missing_layers:#}");
    assert!(
        missing_layers
            .to_string()
            .contains("board has no layers table"),
        "{missing_layers:#}"
    );

    let locked = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    )
    .replace("\r\n", "\n");
    let missing_start = locked.replacen("(start 100.5 50)", "", 1);
    assert_ne!(missing_start, locked);
    let error = export_dsn(Path::new("board.kicad_pcb"), &missing_start, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(error.to_string().contains("missing 'start'"), "{error:#}");

    let missing_edge_start = locked.replacen("(start ", "(not_start ", 1);
    assert_ne!(missing_edge_start, locked);
    let error =
        export_dsn(Path::new("board.kicad_pcb"), &missing_edge_start, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("Edge.Cuts line has no start"),
        "{error:#}"
    );

    let close = locked.rfind(')').unwrap();
    let missing_keepout_flag = format!(
        "{}(zone (layer \"F.Cu\") (keepout (vias allowed)) (polygon (pts (xy 80 30) (xy 90 30) (xy 90 40))))\n{}",
        &locked[..close],
        &locked[close..]
    );
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &missing_keepout_flag,
        &rules(),
    )
    .unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error
            .to_string()
            .contains("is missing keepout 'tracks' rule"),
        "{error:#}"
    );

    let missing_reference = locked.replacen(
        r#"(property "Reference" "R1""#,
        r#"(property "Other" "R1""#,
        1,
    );
    assert_ne!(missing_reference, locked);
    let error = export_dsn(Path::new("board.kicad_pcb"), &missing_reference, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error
            .to_string()
            .contains("footprint has no Reference property"),
        "{error:#}"
    );

    let missing_track_net = locked.replacen(
        "\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t\t(uuid \"cb3de6bf-0cdb-4170-b26a-66acb0373995\")",
        "\t\t(layer \"F.Cu\")\n\t\t(uuid \"cb3de6bf-0cdb-4170-b26a-66acb0373995\")",
        1,
    );
    assert_ne!(missing_track_net, locked);
    let error = export_dsn(Path::new("board.kicad_pcb"), &missing_track_net, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error
            .to_string()
            .contains("locked track segment has no net"),
        "{error:#}"
    );

    let unconnected_track_net = locked.replacen(
        "\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t\t(uuid \"cb3de6bf-0cdb-4170-b26a-66acb0373995\")",
        "\t\t(layer \"F.Cu\")\n\t\t(net \"\")\n\t\t(uuid \"cb3de6bf-0cdb-4170-b26a-66acb0373995\")",
        1,
    );
    assert_ne!(unconnected_track_net, locked);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &unconnected_track_net,
        &rules(),
    )
    .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(reason))
                if reason.contains("locked track segment has no connected net")
        ),
        "{error:#}"
    );

    let missing_via_layers = locked.replacen("\t\t(layers \"F.Cu\" \"B.Cu\")\n", "", 1);
    assert_ne!(missing_via_layers, locked);
    let error =
        export_dsn(Path::new("board.kicad_pcb"), &missing_via_layers, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("locked via has no layers"),
        "{error:#}"
    );

    let empty_via_layers = locked.replacen("(layers \"F.Cu\" \"B.Cu\")", "(layers)", 1);
    assert_ne!(empty_via_layers, locked);
    let error = export_dsn(Path::new("board.kicad_pcb"), &empty_via_layers, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("locked via has no layers"),
        "{error:#}"
    );

    let missing_via_net = locked.replacen(
        "\t\t(locked yes)\n\t\t(net \"GND\")\n\t\t(uuid \"db24f42e-63bc-4e53-a1a7-509928ef3cd6\")",
        "\t\t(locked yes)\n\t\t(uuid \"db24f42e-63bc-4e53-a1a7-509928ef3cd6\")",
        1,
    );
    assert_ne!(missing_via_net, locked);
    let error = export_dsn(Path::new("board.kicad_pcb"), &missing_via_net, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("locked via has no net"),
        "{error:#}"
    );

    let unconnected_via_net = locked.replacen(
        "\t\t(locked yes)\n\t\t(net \"GND\")\n\t\t(uuid \"db24f42e-63bc-4e53-a1a7-509928ef3cd6\")",
        "\t\t(locked yes)\n\t\t(net \"\")\n\t\t(uuid \"db24f42e-63bc-4e53-a1a7-509928ef3cd6\")",
        1,
    );
    assert_ne!(unconnected_via_net, locked);
    let error =
        export_dsn(Path::new("board.kicad_pcb"), &unconnected_via_net, &rules()).unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(reason))
                if reason.contains("locked via has no connected net")
        ),
        "{error:#}"
    );

    let missing_zone_polygon = format!(
        "{}(zone (layer \"F.Cu\") (keepout (tracks not_allowed) (vias allowed)))\n{}",
        &locked[..close],
        &locked[close..]
    );
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &missing_zone_polygon,
        &rules(),
    )
    .unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("has no polygon outline"),
        "{error:#}"
    );

    let missing_pad_layers = locked.replacen(
        "\t\t\t(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n\t\t\t(net \"VCC\")",
        "\t\t\t(net \"VCC\")",
        1,
    );
    assert_ne!(missing_pad_layers, locked);
    let error =
        export_dsn(Path::new("board.kicad_pcb"), &missing_pad_layers, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error.to_string().contains("pad R1-1 has no layers"),
        "{error:#}"
    );
}

#[test]
fn footprint_and_pad_profile_restrictions_are_profile_refusals() {
    let base =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    for (source, expected) in [
        (
            base.replacen("(at 100 50)", "(at 100 50)\n\t\t(clearance 0.3)", 1),
            "footprint has a local clearance override",
        ),
        (
            base.replacen(
                r#"(property "Reference" "R2""#,
                r#"(property "Reference" "R1""#,
                1,
            ),
            "duplicate footprint reference 'R1'",
        ),
        (
            base.replacen(
                r#"(layers "F.Cu" "F.Mask" "F.Paste")"#,
                "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n\t\t\t(clearance 0.3)",
                1,
            ),
            "has a local clearance override",
        ),
        (
            base.replacen(
                r#"(layers "F.Cu" "F.Mask" "F.Paste")"#,
                "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n\t\t\t(remove_unused_layers yes)",
                1,
            ),
            "removes copper on unused layers",
        ),
    ] {
        assert_ne!(source, base);
        let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules()).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<ExportRefusal>(),
                Some(ExportRefusal::Profile(reason)) if reason.contains(expected)
            ),
            "{expected}: {error:#}"
        );
    }
}

#[test]
fn boards_without_routable_pads_are_profile_refusals() {
    for (source, reason) in [
        (
            include_str!(
                "../../../copperpour-core/tests/fixtures/board_polygon_closing_kicad10/board_polygon_closing_kicad10.kicad_pcb"
            ),
            "at least one footprint",
        ),
        (
            include_str!("../../../copperpour-core/tests/fixtures/board_outline_kicad10.kicad_pcb"),
            "at least one connected pad",
        ),
    ] {
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
        assert!(
            matches!(error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(text)) if text.contains(reason)),
            "{error:#}"
        );
    }
}

#[test]
fn incomplete_effective_rules_are_refused() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let mut rules = rules();
    for (drill, expected) in [
        (None, "missing via drill"),
        (
            Some(0.6),
            "via drill 600 um not smaller than diameter 600 um",
        ),
    ] {
        rules.get_mut("GND").unwrap().via_drill_mm = drill;
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules).unwrap_err();
        assert!(
            matches!(error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(text)) if text.contains(expected)),
            "{error:#}"
        );
    }
}

/// `rules()` with every net's track width and clearance at 6 mil, 0.1524 mm.
fn six_mil_rules() -> IpcEffectiveRoutingRules {
    let mut rules = rules();
    for rule in rules.values_mut() {
        rule.track_width_mm = Some(0.1524);
        rule.clearance_mm = Some(0.1524);
    }
    rules
}

/// A 6 mil rule is 152.4 um, not 152, in both the structure's default rule
/// and the net class (#1324).
#[test]
fn six_mil_rules_keep_their_fraction() {
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        TWO_RESISTORS,
        &six_mil_rules(),
    )
    .unwrap();
    let tree = parse_dsn_sexp(&export.dsn).unwrap();
    let structure_rule = tree.find("structure").unwrap().find("rule").unwrap();
    let class = tree.find("network").unwrap().find("class").unwrap();
    for rule in [structure_rule, class.find("rule").unwrap()] {
        for tag in ["width", "clearance"] {
            let value = rule.find(tag).unwrap().get(1).and_then(SexpNode::as_str);
            assert_eq!(value, Some("152.4"), "{tag}: {}", export.dsn);
        }
    }
}

/// Widths or clearances one DSN resolution step (0.1 um) apart stay two
/// classes.
#[test]
fn rules_one_resolution_step_apart_stay_distinct() {
    for tag in ["width", "clearance"] {
        let mut rules = six_mil_rules();
        let gnd = rules.get_mut("GND").unwrap();
        if tag == "width" {
            gnd.track_width_mm = Some(0.1523);
        } else {
            gnd.clearance_mm = Some(0.1523);
        }
        let export = export_dsn(Path::new("board.kicad_pcb"), TWO_RESISTORS, &rules).unwrap();
        let tree = parse_dsn_sexp(&export.dsn).unwrap();
        let classes = tree.find("network").unwrap().find_all("class");
        let values = classes
            .iter()
            .flat_map(|class| {
                let rule = class.find("rule").unwrap().find(tag).unwrap();
                let value = rule.get(1).and_then(SexpNode::as_str).unwrap();
                class.children().unwrap()[2..]
                    .iter()
                    .filter_map(SexpNode::as_str)
                    .map(move |net| (net, value))
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(classes.len(), 2, "{tag}: {}", export.dsn);
        assert_eq!(
            values,
            BTreeMap::from([("GND", "152.3"), ("VCC", "152.4")]),
            "{tag}"
        );
    }
}

/// KiCad 10.0.8's DSN of the two-resistor board with a 6 mil Default class
/// on GND and an 8 mil `Power` class on VCC that share one via. See its README.
const FRACTIONAL_RULES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fractional_rules.native-kicad-10.dsn"
);

/// The fixture's rules: 6 mil, with VCC's track width at 8 mil, 0.2032 mm.
fn fractional_rules() -> IpcEffectiveRoutingRules {
    let mut rules = six_mil_rules();
    rules.get_mut("VCC").unwrap().track_width_mm = Some(0.2032);
    rules
}

/// Adoption matches KiCad's fractional class rules, keeps one record of the
/// via the two classes share, and refuses rules one resolution step away
/// from KiCad's, in width or in clearance (#1324).
#[test]
fn native_fractional_rules_are_matched() {
    let adopt = |rules: &IpcEffectiveRoutingRules| {
        prepare_export(Path::new("board.kicad_pcb"), TWO_RESISTORS, rules)
            .and_then(|snapshot| snapshot.adopt_native(FRACTIONAL_RULES_NATIVE.to_string()))
    };
    let adopted = adopt(&fractional_rules()).unwrap();
    assert_eq!(adopted.dsn, FRACTIONAL_RULES_NATIVE);
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let classes = manifest
        .nets
        .iter()
        .map(|net| (net.name.as_str(), net.class_name.as_str()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        classes,
        BTreeMap::from([("GND", "kicad_default"), ("VCC", "Power")])
    );
    let vias = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "via")
        .map(|padstack| padstack.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(vias, ["Via[0-1]_600:300_um"]);

    for (width, clearance) in [(0.2033, 0.1524), (0.2032, 0.1525)] {
        let mut rules = fractional_rules();
        let vcc = rules.get_mut("VCC").unwrap();
        vcc.track_width_mm = Some(width);
        vcc.clearance_mm = Some(clearance);
        let error = adopt(&rules).unwrap_err().to_string();
        assert!(
            error.contains("native DSN changed width or clearance for class"),
            "{width} {clearance}: {error}"
        );
    }
}

/// KiCad 10.0.9's DSN of a board whose GND and VCC are in net classes `GND` and
/// `PWR_LOGIC` with the Default class's rules, and of one stock capacitor at four
/// angles on each side. See its README.
const IDENTICAL_CLASSES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_identical_classes.kicad_pcb");
const IDENTICAL_CLASSES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.native-kicad-10.dsn"
);

fn adopt_identical_classes(native: String) -> Result<ExportBundle> {
    adopt_native_source(IDENTICAL_CLASSES, &native_fixture_rules(), native)
}

/// KiCad writes a class per net class where Copperpour groups nets by their rules, and
/// its empty default class; each net takes the class KiCad put it in (#1880).
#[test]
fn native_classes_of_identical_rules_are_adopted() {
    assert!(IDENTICAL_CLASSES_NATIVE.contains("(class kicad_default\n"));
    assert_eq!(native_baseline(IDENTICAL_CLASSES).class_count, 1);

    let adopted = adopt_identical_classes(IDENTICAL_CLASSES_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, IDENTICAL_CLASSES_NATIVE);
    assert_eq!(adopted.class_count, 2);
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let classes = manifest
        .nets
        .iter()
        .map(|net| (net.name.as_str(), net.class_name.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(classes, [("GND", "GND"), ("VCC", "PWR_LOGIC")]);
}

/// The same board with a 0.8 / 0.4 mm via in both classes, which leaves the Default
/// class's 0.6 / 0.3 mm one unused, and Freerouting 2.6.0's session for it.
const UNUSED_VIA_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.other_via.native-kicad-10.dsn"
);
const UNUSED_VIA_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.other_via.native-kicad-10.freerouting-2.6.0.ses"
);

fn adopt_with_unused_via(native: String) -> Result<ExportBundle> {
    let mut rules = native_fixture_rules();
    for rule in rules.values_mut() {
        rule.via_diameter_mm = Some(0.8);
        rule.via_drill_mm = Some(0.4);
    }
    adopt_native_source(IDENTICAL_CLASSES, &rules, native)
}

/// KiCad lists its empty default class's via and Freerouting repeats it in its session, so
/// the manifest records it, without the drill that only a routed via needs (#1918).
#[test]
fn a_native_via_of_only_an_empty_class_is_recorded_as_unused() {
    let adopted = adopt_with_unused_via(UNUSED_VIA_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, UNUSED_VIA_NATIVE);
    assert_eq!(adopted.class_count, 2);
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let vias = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|padstack| padstack["purpose"] != "pad")
        .cloned()
        .collect::<Vec<_>>();
    let via = |name: &str, purpose: &str, size: i64, drill: Option<i64>| {
        let mut via = serde_json::json!({
            "name": name, "purpose": purpose, "shape": "circle", "layers": ["F.Cu", "B.Cu"],
            "size_x_um": size, "size_y_um": size, "drill_um": drill, "size_nm": size * 1_000,
        });
        if let Some(drill) = drill {
            via["drill_nm"] = (drill * 1_000).into();
        }
        via
    };
    assert_eq!(
        vias,
        [
            via("Via[0-1]_600:300_um", "unused_via", 600, None),
            via("Via[0-1]_800:400_um", "via", 800, Some(400)),
        ]
    );
}

/// KiCad also lists a locked via whose size is no class's. Its session imports, and the
/// via, which Freerouting leaves out of the routes, is not created again (#1918).
#[test]
fn a_native_locked_via_of_no_class_is_recorded_as_unused() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_other_via.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_other_via.native-kicad-10.dsn"
    );
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_other_via.native-kicad-10.freerouting-2.6.0.ses"
    );
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, source).unwrap();
    let adopted = prepare_export(&board, source, &native_fixture_rules())
        .and_then(|snapshot| snapshot.adopt_native(native.to_string()))
        .unwrap();
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let unused = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == UNUSED_VIA)
        .map(|padstack| (padstack.name.as_str(), padstack.size_x_um))
        .collect::<Vec<_>>();
    assert_eq!(unused, [("Via[0-1]_700:350_um", 700)]);

    let plan =
        crate::specctra_ses::parse_import_plan(&board, source, &adopted.manifest, ses).unwrap();
    assert_eq!((plan.tracks.len(), plan.vias.len()), (6, 0));
}

/// An unused via must still be the round through via the import can check.
#[test]
fn an_unused_native_via_of_another_shape_is_refused() {
    let from = UNUSED_VIA_NATIVE
        .find("(padstack \"Via[0-1]_600:300_um\"")
        .unwrap();
    let (head, via) = UNUSED_VIA_NATIVE.split_at(from);
    let not_round = "native DSN via 'Via[0-1]_600:300_um' is not a round through via";
    for (old, new, expected) in [
        ("(circle B.Cu 600)", "(circle B.Cu 500)", not_round),
        ("(circle B.Cu 600)", "(circle F.Cu 600)", not_round),
        (
            "(circle F.Cu 600)",
            "(rect F.Cu -300 -300 300 300)",
            not_round,
        ),
        (
            "Via[0-1]_600:300_um",
            "other",
            "native DSN omitted via 'Via[0-1]_600:300_um'",
        ),
    ] {
        let edited = via.replacen(old, new, 1);
        assert_ne!(edited, via);
        let error = adopt_with_unused_via(format!("{head}{edited}"))
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected, "{new}");
    }
    // The manifest records a via to the nanometre (#1935).
    let fractional = via.replace(" 600))", " 600.5))");
    assert_eq!(fractional.matches(" 600.5))").count(), 2);
    let adopted = adopt_with_unused_via(format!("{head}{fractional}")).unwrap();
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let unused = manifest
        .padstacks
        .iter()
        .find(|padstack| padstack.purpose == UNUSED_VIA)
        .unwrap();
    assert_eq!((unused.size_x_um, unused.size_nm), (601, Some(600_500)));
}

/// Freerouting's session with the unused via in its library imports; one that routes with
/// that via, or gives it another size, is refused, as is the record under an older schema.
#[test]
fn a_session_repeating_the_unused_via_imports_without_using_it() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, IDENTICAL_CLASSES).unwrap();
    let adopted = adopt_with_unused_via(UNUSED_VIA_NATIVE.to_string()).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    manifest["board_path"] = board.display().to_string().into();
    let plan = |manifest: &serde_json::Value, ses: &str| {
        crate::specctra_ses::parse_import_plan(
            &board,
            IDENTICAL_CLASSES,
            &manifest.to_string(),
            ses,
        )
    };

    let planned = plan(&manifest, UNUSED_VIA_SES).unwrap();
    let vias = planned
        .vias
        .iter()
        .map(|via| (via.padstack_name.as_str(), via.size_mm, via.drill_mm))
        .collect::<Vec<_>>();
    assert_eq!(vias, [("Via[0-1]_800:400_um", 0.8, 0.4); 2]);

    for (old, new, expected) in [
        (
            "(via \"Via[0-1]_800:400_um\" 1023135",
            "(via \"Via[0-1]_600:300_um\" 1023135",
            "SES via on net 'GND' uses padstack 'Via[0-1]_600:300_um', which no net's class uses",
        ),
        (
            "(circle B.Cu 6000 0 0)",
            "(circle B.Cu 5000 0 0)",
            "SES via padstack 'Via[0-1]_600:300_um' geometry differs from the manifest",
        ),
    ] {
        let edited = UNUSED_VIA_SES.replacen(old, new, 1);
        assert_ne!(edited, UNUSED_VIA_SES);
        let error = plan(&manifest, &edited).unwrap_err();
        assert_eq!(format!("{error:#}"), expected);
    }

    manifest["schema_version"] = 11.into();
    let error = plan(&manifest, UNUSED_VIA_SES).unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        "manifest records unused via 'Via[0-1]_600:300_um' under schema 11, before 12"
    );
}

/// The same board with a 0.8004 / 0.4002 mm via in both classes and a 0.6004 / 0.3002 mm
/// one in the unused Default class, and Freerouting 2.6.0's session for it (#1935).
const FRACTIONAL_VIA_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.fractional_via.native-kicad-10.dsn"
);
const FRACTIONAL_VIA_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.fractional_via.native-kicad-10.freerouting-2.6.0.ses"
);

/// The same with a 0.8005 mm via, an odd number of the DSN's 0.1 um steps.
const ODD_VIA_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.odd_via.native-kicad-10.dsn"
);
const ODD_VIA_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_identical_classes.odd_via.native-kicad-10.freerouting-2.6.0.ses"
);

fn fractional_via_rules(diameter_mm: f64) -> IpcEffectiveRoutingRules {
    let mut rules = native_fixture_rules();
    for rule in rules.values_mut() {
        rule.via_diameter_mm = Some(diameter_mm);
        rule.via_drill_mm = Some(0.4002);
    }
    rules
}

fn plan_fractional_via(manifest: &str, ses: &str) -> Result<crate::specctra_ses::SesImportPlan> {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, IDENTICAL_CLASSES).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
    manifest["board_path"] = board.display().to_string().into();
    crate::specctra_ses::parse_import_plan(&board, IDENTICAL_CLASSES, &manifest.to_string(), ses)
}

/// KiCad's DSN of vias that are not whole micrometres is adopted, and its session places
/// vias of the net class's size, as KiCad's own import of it does (#1935).
#[test]
fn native_vias_of_fractional_micrometre_sizes_import_at_the_class_size() {
    let adopted = adopt_native_source(
        IDENTICAL_CLASSES,
        &fractional_via_rules(0.8004),
        FRACTIONAL_VIA_NATIVE.to_string(),
    )
    .unwrap();
    assert_eq!(adopted.dsn, FRACTIONAL_VIA_NATIVE);
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let vias = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose != "pad")
        .map(|padstack| {
            (
                padstack.name.as_str(),
                padstack.purpose.as_str(),
                (padstack.size_x_um, padstack.drill_um),
                (padstack.size_nm, padstack.drill_nm),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        vias,
        [
            (
                "Via[0-1]_600.4:300.2_um",
                UNUSED_VIA,
                (600, None),
                (Some(600_400), None)
            ),
            (
                "Via[0-1]_800.4:400.2_um",
                "via",
                (800, Some(400)),
                (Some(800_400), Some(400_200))
            ),
        ]
    );

    // KiCad 10.0.9's `ImportSpecctraSES` of the session: two vias of 0.8004 / 0.4002 mm.
    let plan = plan_fractional_via(&adopted.manifest, FRACTIONAL_VIA_SES).unwrap();
    let vias = plan
        .vias
        .iter()
        .map(|via| {
            (
                via.net_name.as_str(),
                (via.x_mm * 1e4).round() / 1e4,
                (via.y_mm * 1e4).round() / 1e4,
                via.size_mm,
                via.drill_mm,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        vias,
        [
            ("VCC", 99.6799, 49.2684, 0.8004, 0.4002),
            ("GND", 102.3136, 50.0, 0.8004, 0.4002),
        ]
    );
}

/// Freerouting rounds a via's radius to its resolution, so it writes a 0.8005 mm via as
/// 0.8006 mm. The import accepts that and places the class's via; KiCad 10.0.9's own import
/// places the session's 0.8006 mm (#1935).
#[test]
fn a_session_via_of_a_rounded_radius_imports_at_the_class_size() {
    let adopted = adopt_native_source(
        IDENTICAL_CLASSES,
        &fractional_via_rules(0.8005),
        ODD_VIA_NATIVE.to_string(),
    )
    .unwrap();
    assert_eq!(ODD_VIA_SES.matches("Cu 8006 0 0)").count(), 2);
    let plan = plan_fractional_via(&adopted.manifest, ODD_VIA_SES).unwrap();
    let vias = plan
        .vias
        .iter()
        .map(|via| (via.net_name.as_str(), via.size_mm, via.drill_mm))
        .collect::<Vec<_>>();
    assert_eq!(vias, [("VCC", 0.8005, 0.4002), ("GND", 0.8005, 0.4002)]);

    // The diameter itself is not what Freerouting writes, nor is the next even one.
    for diameter in ["8005", "8004", "8008"] {
        let ses = ODD_VIA_SES.replacen("Cu 8006 0 0)", &format!("Cu {diameter} 0 0)"), 1);
        let error = plan_fractional_via(&adopted.manifest, &ses).unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "SES via padstack 'Via[0-1]_800.5:400.2_um' geometry differs from the manifest",
            "{diameter}"
        );
    }
}

/// A native via or a session via a tenth of a micrometre off the class's is refused.
#[test]
fn a_fractional_via_a_tenth_of_a_micrometre_off_is_refused() {
    let native = FRACTIONAL_VIA_NATIVE.replacen("(circle B.Cu 800.4)", "(circle B.Cu 800.5)", 1);
    assert_ne!(native, FRACTIONAL_VIA_NATIVE);
    let error = adopt_native_source(IDENTICAL_CLASSES, &fractional_via_rules(0.8004), native)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("native DSN changed via geometry for class"),
        "{error}"
    );

    let adopted = adopt_native_source(
        IDENTICAL_CLASSES,
        &fractional_via_rules(0.8004),
        FRACTIONAL_VIA_NATIVE.to_string(),
    )
    .unwrap();
    for (old, new, name) in [
        (
            "(circle B.Cu 8004 0 0)",
            "(circle B.Cu 8005 0 0)",
            "800.4:400.2",
        ),
        (
            "(circle F.Cu 6004 0 0)",
            "(circle F.Cu 6003 0 0)",
            "600.4:300.2",
        ),
    ] {
        let ses = FRACTIONAL_VIA_SES.replacen(old, new, 1);
        assert_ne!(ses, FRACTIONAL_VIA_SES);
        let error = plan_fractional_via(&adopted.manifest, &ses).unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            format!("SES via padstack 'Via[0-1]_{name}_um' geometry differs from the manifest")
        );
    }
}

/// The Rust writer's DSN and manifest keep the class's via to the nanometre.
#[test]
fn rust_export_keeps_a_fractional_via_size() {
    let export = prepare_export(
        Path::new("board.kicad_pcb"),
        IDENTICAL_CLASSES,
        &fractional_via_rules(0.8004),
    )
    .unwrap()
    .export_rust()
    .unwrap();
    assert!(
        export.dsn.contains("(circle F.Cu 800.4)") && export.dsn.contains("(circle B.Cu 800.4)"),
        "{}",
        export.dsn
    );
    let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
    let via = manifest
        .padstacks
        .iter()
        .find(|padstack| padstack.purpose == "via")
        .unwrap();
    assert_eq!(
        (via.size_x_um, via.drill_um, via.size_nm, via.drill_nm),
        (800, Some(400), Some(800_400), Some(400_200))
    );
}

/// The Rust writer prints a via's diameter to six figures, as KiCad 10 does, and the
/// manifest keeps it to the nanometre.
#[test]
fn rust_export_prints_a_via_diameter_to_six_figures() {
    let export = prepare_export(
        Path::new("board.kicad_pcb"),
        IDENTICAL_CLASSES,
        &fractional_via_rules(1.000456),
    )
    .unwrap()
    .export_rust()
    .unwrap();
    assert_eq!(
        export.dsn.matches("Cu 1000.46)").count(),
        2,
        "{}",
        export.dsn
    );
    assert!(!export.dsn.contains("1000.456"), "{}", export.dsn);
    let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
    assert!(
        manifest
            .padstacks
            .iter()
            .any(|padstack| padstack.size_nm == Some(1_000_456))
    );
}

/// Each class of identical rules is held to the board's rules, not only the first.
#[test]
fn native_classes_of_identical_rules_are_each_checked() {
    let (before, gnd) = IDENTICAL_CLASSES_NATIVE.split_once("(class GND").unwrap();
    let (head, logic) = before.split_once("(class PWR_LOGIC").unwrap();
    let native = |logic: &str, gnd: &str| format!("{head}(class PWR_LOGIC{logic}(class GND{gnd}");
    assert_eq!(native(logic, gnd), IDENTICAL_CLASSES_NATIVE);

    let wide = |class: &str| class.replacen("(width 200)", "(width 250)", 1);
    let close = |class: &str| class.replacen("(clearance 200)", "(clearance 150)", 1);
    let rules = "native DSN changed width or clearance for class";
    for (dsn, expected) in [
        (
            native(&wide(logic), gnd),
            format!("{rules} 'PWR_LOGIC' of net 'VCC'"),
        ),
        (
            native(logic, &wide(gnd)),
            format!("{rules} 'GND' of net 'GND'"),
        ),
        (
            native(logic, &close(gnd)),
            format!("{rules} 'GND' of net 'GND'"),
        ),
        (
            native(&logic.replacen(" VCC", " VCC GND", 1), gnd),
            "native DSN puts net 'GND' in two classes".to_string(),
        ),
        (
            native(&logic.replacen(" VCC", "", 1), gnd),
            "native DSN has no class for net 'VCC'".to_string(),
        ),
        (
            native(&logic.replacen(" VCC", " VCC NOPE", 1), gnd),
            "DSN contains an invalid or duplicate class 'PWR_LOGIC'".to_string(),
        ),
    ] {
        assert_ne!(dsn, IDENTICAL_CLASSES_NATIVE);
        let error = adopt_identical_classes(dsn).unwrap_err().to_string();
        assert_eq!(error, expected);
    }
}

/// KiCad keeps the user's net class names. One named exactly like an unrouted class is
/// refused, as routing would leave its nets out; one that only starts like it is adopted
/// (#1939).
#[test]
fn a_native_class_named_like_an_unrouted_one_is_refused() {
    let named = |class: &str| {
        adopt_identical_classes(
            IDENTICAL_CLASSES_NATIVE
                .replace("(class PWR_LOGIC VCC", &format!("(class {class} VCC")),
        )
    };
    let error = named("copperpour_unrouted_0001").unwrap_err().to_string();
    assert_eq!(
        error,
        "native DSN class 'copperpour_unrouted_0001' has a name Copperpour reserves for nets \
         left out of routing; rename that net class"
    );

    let adopted = named("copperpour_unrouted_signals").unwrap();
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    assert!(
        manifest
            .nets
            .iter()
            .any(|net| net.name == "VCC" && net.class_name == "copperpour_unrouted_signals"),
        "{}",
        adopted.manifest
    );
}

/// Two classes of one rule set must use the via of the board's rules, under one name.
#[test]
fn native_vias_of_identical_rules_are_checked_per_net() {
    let from = IDENTICAL_CLASSES_NATIVE
        .find("    (padstack \"Via[0-1]_600:300_um\"")
        .unwrap();
    let end = "      (attach off)\n    )\n";
    let to = from + IDENTICAL_CLASSES_NATIVE[from..].find(end).unwrap() + end.len();
    let via = &IDENTICAL_CLASSES_NATIVE[from..to];
    // The last class, GND, uses a second via padstack.
    let other_via = |padstack: String| {
        let (before, gnd) = IDENTICAL_CLASSES_NATIVE.split_once("(class GND").unwrap();
        let before = before.replacen(via, &format!("{via}{padstack}"), 1);
        let gnd = gnd.replacen("Via[0-1]_600:300_um", "other", 1);
        format!("{before}(class GND{gnd}")
    };
    let renamed = via.replacen("Via[0-1]_600:300_um", "other", 1);
    let smaller = renamed.replace(" 600)", " 500)");
    assert_ne!(smaller, renamed);
    for (padstack, expected) in [
        (
            smaller,
            "native DSN changed via geometry for class 'GND' of net 'GND'",
        ),
        (
            renamed,
            "native DSN maps one via rule to inconsistent padstacks",
        ),
    ] {
        let error = adopt_identical_classes(other_via(padstack))
            .unwrap_err()
            .to_string();
        assert_eq!(error, expected);
    }
}

/// KiCad names an image per way it writes a turned footprint's courtyard. The pads are
/// the same, C108's included, whose turn is a whole one: -90 less 270 (#1880).
#[test]
fn native_images_of_a_turned_footprint_are_adopted() {
    let adopted = adopt_identical_classes(IDENTICAL_CLASSES_NATIVE.to_string()).unwrap();
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let capacitors = manifest
        .components
        .iter()
        .filter(|component| component.reference.starts_with('C'))
        .collect::<Vec<_>>();
    assert_eq!(capacitors.len(), 8);
    let images = capacitors
        .iter()
        .map(|component| component.image_name.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(images.len(), 6, "{images:?}");
    let padstacks = capacitors
        .iter()
        .flat_map(|component| &component.pads)
        .map(|pad| pad.padstack_name.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        padstacks,
        BTreeSet::from(["RoundRect[T]Pad_900.000000x950.000000_225.000000_um_0.000000_0"])
    );
}

#[test]
fn unlocked_routing_is_refused_before_export() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb")
            .replace(
                "\n)",
                "\n  (segment (start 1 1) (end 2 2) (width 0.2) (layer \"F.Cu\") (net 1))\n)",
            );
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("existing track segment"), "{error}");
}

#[test]
fn locked_tracks_and_vias_are_exported_as_fixed_wiring() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    assert!(export.dsn.contains("(type fix)"));
    assert!(export.dsn.contains("(path F.Cu 250"));
    // The names a DSN, its manifest and Freerouting's SES share (Copperpour/Copperpour#250).
    for name in [
        "(via copperpour_via_",
        "(image copperpour_image_",
        "(pin copperpour_pad_",
        "(class copperpour_class_",
    ] {
        assert!(export.dsn.contains(name), "{name}");
    }
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["existing_routing"], true);
    assert_eq!(manifest["supported_profile"]["locked_track_count"], 1);
    assert_eq!(manifest["supported_profile"]["locked_via_count"], 1);
}

/// A locked track's width is KiCad's own text for it: 6 mil keeps its fraction, 0.15245 mm
/// its last nanometres, and 1.234567 mm six figures (#1996).
#[test]
fn locked_tracks_keep_the_width_kicad_writes() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_width.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_width.native-kicad-10.dsn"
    );
    let fixed_widths = |dsn: &str| {
        let root = parse_dsn_sexp(dsn).unwrap();
        root.find("wiring")
            .unwrap()
            .find_all("wire")
            .into_iter()
            .map(|wire| {
                assert_eq!(wire.find_str("type"), Some("fix"));
                let path = wire.find("path").unwrap();
                let atom = |index| path.get(index).and_then(SexpNode::as_str).unwrap();
                (atom(1).to_string(), atom(2).to_string())
            })
            .collect::<BTreeSet<_>>()
    };
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let expected = [("B.Cu", "1234.57"), ("B.Cu", "152.45"), ("F.Cu", "152.4")]
        .map(|(layer, width)| (layer.to_string(), width.to_string()));
    assert_eq!(fixed_widths(native), BTreeSet::from(expected));
    assert_eq!(fixed_widths(&export.dsn), fixed_widths(native));
}

const FRACTIONAL_POINTS: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_points.kicad_pcb"
);

/// Locked tracks and vias are where KiCad writes them: micrometres with their fraction, to
/// six figures (#1998).
#[test]
fn locked_tracks_and_vias_keep_the_positions_kicad_writes() {
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_fractional_points.native-kicad-10.dsn"
    );
    // Each wire's layer and points, and each via's point.
    let fixed_positions = |dsn: &str| {
        let root = parse_dsn_sexp(dsn).unwrap();
        let wiring = root.find("wiring").unwrap();
        let atoms = |node: &SexpNode, from: usize| {
            (from..)
                .map_while(|index| node.get(index).and_then(SexpNode::as_str))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let wires = wiring.find_all("wire").into_iter().map(|wire| {
            assert_eq!(wire.find_str("type"), Some("fix"));
            let mut path = atoms(wire.find("path").unwrap(), 1);
            path.remove(1); // width
            path.join(" ")
        });
        let vias = wiring.find_all("via").into_iter().map(|via| {
            assert_eq!(via.find_str("type"), Some("fix"));
            format!("via {}", atoms(via, 2).join(" "))
        });
        // Sorted, not a set: a wire or via written twice must differ.
        let mut fixed = wires.chain(vias).collect::<Vec<_>>();
        fixed.sort();
        fixed
    };
    let export = export_dsn(Path::new("board.kicad_pcb"), FRACTIONAL_POINTS, &rules()).unwrap();
    let expected = [
        "B.Cu 95123.6 -50047.6 104988 -49876.5",
        "F.Cu 100500 -50000 95123.6 -50047.6",
        "via 95123.6 -50047.6",
    ];
    assert_eq!(fixed_positions(native), expected);
    assert_eq!(fixed_positions(&export.dsn), fixed_positions(native));
}

/// A track within one whole micrometre is exported, unless six figures write both its ends as
/// one point (#1998).
#[test]
fn a_locked_track_whose_ends_are_written_as_one_point_is_refused() {
    let export = |start: &str| {
        let source = FRACTIONAL_POINTS.replacen("(start 100.5 50)", start, 1);
        assert_ne!(source, FRACTIONAL_POINTS);
        export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
    };
    let dsn = export("(start 95.1237 50.0476)").unwrap().dsn;
    assert!(
        dsn.contains("(path F.Cu 250 95123.7 -50047.6 95123.6 -50047.6)"),
        "{dsn}"
    );
    let error = export("(start 95.12362 50.04762)").unwrap_err();
    assert!(
        matches!(error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(reason)) if reason == "locked track segment has zero length"),
        "{error:#}"
    );
}

#[test]
fn locked_wiring_outside_the_routing_profile_is_a_refusal() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    for (case, expected) in [
        ("track", "locked track uses unknown routing net 'isolated'"),
        ("via", "locked via uses unknown routing net 'isolated'"),
    ] {
        let mut snapshot = prepare_export(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
        match case {
            "track" => snapshot.locked_routing.tracks[0].net = "isolated".into(),
            _ => snapshot.locked_routing.vias[0].net = "isolated".into(),
        }
        let error = snapshot.export_rust().unwrap_err();
        assert!(
            matches!(error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(reason)) if reason.contains(expected)),
            "{error:#}"
        );
    }
}

/// A locked via of its class's fractional size uses the class's padstack, and one whose
/// diameter or drill is a fraction of a micrometre off gets its own (#1935).
#[test]
fn locked_via_of_a_fractional_class_size_is_compared_to_the_nanometre() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    let mut rules = rules();
    for rule in rules.values_mut() {
        rule.via_diameter_mm = Some(0.6004);
        rule.via_drill_mm = Some(0.3002);
    }
    for (size, drill, expected, diameter) in [
        ("0.6004", "0.3002", "copperpour_via_0001", 600.4),
        ("0.6003", "0.3002", "copperpour_locked_via_0001", 600.3),
        ("0.6004", "0.3003", "copperpour_locked_via_0001", 600.4),
    ] {
        // Only the locked via has a one-number size and a drill.
        assert_eq!(source.matches("(size 0.6)").count(), 1);
        assert_eq!(source.matches("(drill 0.3)").count(), 1);
        let board = source
            .replacen("(size 0.6)", &format!("(size {size})"), 1)
            .replacen("(drill 0.3)", &format!("(drill {drill})"), 1);
        let export = prepare_export(Path::new("board.kicad_pcb"), &board, &rules)
            .unwrap()
            .export_rust()
            .unwrap();
        let mut tokenizer = ListTokenizer::new(BufReader::new(Cursor::new(export.dsn.as_bytes())));
        let pcb = dsn::DsnFile::read_dsn(&mut tokenizer).unwrap().pcb;
        let wired = pcb
            .wiring
            .vias
            .iter()
            .map(|via| via.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(wired, [expected], "{size} / {drill}");
        let padstack = pcb
            .library
            .padstacks
            .iter()
            .find(|padstack| padstack.name == expected)
            .unwrap();
        assert!(
            padstack.shapes.iter().all(
                |shape| matches!(shape, dsn::Shape::Circle(circle) if circle.diameter == diameter)
            ),
            "{size} / {drill}"
        );
    }
}

#[test]
fn locked_via_of_another_size_than_its_class_gets_a_padstack_of_its_own() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    let mut snapshot = prepare_export(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let class_via = snapshot.locked_routing.vias[0].clone();
    // Another diameter twice, the same diameter with another drill, and another drill alone.
    for (step_nm, diameter_um, drill_um) in [
        (1_000_000, 800, 400),
        (2_000_000, 800, 400),
        (3_000_000, 800, 300),
        (4_000_000, 600, 250),
    ] {
        snapshot.locked_routing.vias.push(LockedViaModel {
            at_nm: (class_via.at_nm.0 + step_nm, class_via.at_nm.1),
            diameter_nm: diameter_um * 1_000,
            drill_nm: drill_um * 1_000,
            ..class_via.clone()
        });
    }
    let copper_layers = snapshot.copper_layers.len();
    let export = snapshot.export_rust().unwrap();
    let mut tokenizer = ListTokenizer::new(BufReader::new(Cursor::new(export.dsn.as_bytes())));
    let pcb = dsn::DsnFile::read_dsn(&mut tokenizer).unwrap().pcb;

    // The class's via keeps its padstack; the others get one per diameter and drill, numbered
    // in order of size, and the two of one size share theirs.
    let wired = pcb
        .wiring
        .vias
        .iter()
        .map(|via| via.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        wired,
        [
            "copperpour_via_0001",
            "copperpour_locked_via_0003",
            "copperpour_locked_via_0003",
            "copperpour_locked_via_0002",
            "copperpour_locked_via_0001"
        ]
    );
    for (name, diameter) in [
        ("copperpour_locked_via_0001", 600.0),
        ("copperpour_locked_via_0002", 800.0),
        ("copperpour_locked_via_0003", 800.0),
    ] {
        let locked = pcb
            .library
            .padstacks
            .iter()
            .find(|padstack| padstack.name == name)
            .unwrap();
        assert_eq!(locked.shapes.len(), copper_layers, "{name}");
        assert!(
            locked.shapes.iter().all(
                |shape| matches!(shape, dsn::Shape::Circle(circle) if circle.diameter == diameter)
            ),
            "{name}"
        );
    }

    // New vias keep the class's size, and the manifest the session is read against names it
    // alone.
    assert_eq!(pcb.structure.via.names, ["copperpour_via_0001"]);
    assert!(
        pcb.network
            .classes
            .iter()
            .all(|class| class.circuit.use_via == "copperpour_via_0001")
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    let manifest_vias = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|padstack| padstack["purpose"] == "via")
        .map(|padstack| padstack["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(manifest_vias, ["copperpour_via_0001"]);
    assert_eq!(manifest["supported_profile"]["locked_via_count"], 5);
}

#[test]
fn freerouting_session_preserves_locked_routing_outside_the_import_plan() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.native-kicad-10.dsn"
    );
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.freerouting-2.3.0.ses"
    );
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("specctra_two_resistors_locked.kicad_pcb");
    std::fs::write(&board_path, source).unwrap();
    let baseline = export_dsn(&board_path, source, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, native.to_string()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(&board_path, source, &adopted.manifest, ses)
        .unwrap();
    assert_eq!(plan.locked_track_count, 1);
    assert_eq!(plan.locked_via_count, 1);
    assert!(!plan.tracks.is_empty() || !plan.vias.is_empty());
}

/// Freerouting 2.6.0's session for `specctra_pad_offsets` has two segments whose ends the
/// DSN writes as one point, and in each a separate wire ends on the far end. The import
/// leaves both out, and the board with the rest locked exports again, those wires still
/// meeting (#2115).
#[test]
fn a_real_session_with_tiny_segments_exports_again_once_locked() {
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_pad_offsets.native-kicad-10.freerouting-2.6.0.ses"
    );
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_pad_offsets.kicad_pcb");
    std::fs::write(&board, PAD_OFFSETS).unwrap();
    let adopted = prepare_export(&board, PAD_OFFSETS, &native_fixture_rules())
        .and_then(|snapshot| snapshot.adopt_native(PAD_OFFSETS_NATIVE.to_string()))
        .unwrap();
    let plan = crate::specctra_ses::parse_import_plan(&board, PAD_OFFSETS, &adopted.manifest, ses)
        .unwrap();
    // The session's 40 segments.
    assert_eq!(plan.tracks.len(), 38);
    let dropped = plan
        .dropped_tracks
        .iter()
        .map(|t| format!("{} {:.4} {:.4}", t.layer, t.x1_mm, t.y1_mm))
        .collect::<Vec<_>>();
    assert_eq!(dropped, ["B.Cu 118.0909 41.0387", "B.Cu 120.9397 39.0917"]);

    let segments = plan
        .tracks
        .iter()
        .map(|t| {
            format!(
                "\t(segment (start {:.6} {:.6}) (end {:.6} {:.6}) (width {}) (locked yes) (layer \"{}\") (net \"{}\"))\n",
                t.x1_mm, t.y1_mm, t.x2_mm, t.y2_mm, t.width_mm, t.layer, t.net_name
            )
        })
        .collect::<String>();
    let locked = PAD_OFFSETS.replacen("\t(embedded_fonts no)\n)", &format!("{segments})"), 1);
    let dsn = export_dsn(&board, &locked, &native_fixture_rules())
        .unwrap()
        .dsn;
    assert_eq!(dsn.matches("(type fix)").count(), 38);
    // At each dropped segment, the ends of the two wires it joined.
    for (point, ends) in [("118091 -41038.7", 2), ("120940 -39091.7", 2)] {
        assert_eq!(dsn.matches(point).count(), ends, "{point}: {dsn}");
    }
}

#[test]
fn locked_arcs_are_refused_instead_of_approximated() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked_arc.kicad_pcb"
    );
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("locked routed arc"), "{error}");
    assert!(error.contains("without approximation"), "{error}");
}

#[test]
fn branched_outline_is_refused() {
    let source = include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb")
        .replace(
            "\n)",
            "\n  (gr_line (start 80 30) (end 90 40) (stroke (width 0.05) (type default)) (layer \"Edge.Cuts\") (uuid \"branch\"))\n)",
        );
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("degree"), "{error}");
}

const ROUNDED_OUTLINE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rounded_outline.kicad_pcb");

fn point_segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let delta = (b.0 - a.0, b.1 - a.1);
    let t = (((point.0 - a.0) * delta.0 + (point.1 - a.1) * delta.1)
        / (delta.0 * delta.0 + delta.1 * delta.1))
        .clamp(0.0, 1.0);
    (point.0 - a.0 - t * delta.0).hypot(point.1 - a.1 - t * delta.1)
}

fn boundary_points(dsn: &str) -> Vec<(f64, f64)> {
    let tree = parse_dsn_sexp(dsn).unwrap();
    let path = tree
        .find("structure")
        .unwrap()
        .find("boundary")
        .unwrap()
        .find("path")
        .unwrap();
    path.children().unwrap()[3..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            (
                pair[0].as_str().unwrap().parse().unwrap(),
                pair[1].as_str().unwrap().parse().unwrap(),
            )
        })
        .collect()
}

#[test]
fn rounded_outline_arc_is_flattened_and_closed() {
    let outline = boundary_of(ROUNDED_OUTLINE).unwrap().outline;
    assert_eq!(outline.first(), outline.last());
    // Three convex corners (12 chords each), one concave notch (19), four lines.
    assert_eq!(outline.len(), 12 * 3 + 19 + 4 + 1);
}

#[test]
fn exporter_accepts_rounded_outline_arcs_and_reports_tolerance() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("rounded.kicad_pcb");
    std::fs::write(
        board_path.with_extension("kicad_pro"),
        include_str!("../../../copperpour-core/tests/fixtures/specctra_rounded_outline.kicad_pro"),
    )
    .unwrap();
    let export = export_dsn(&board_path, ROUNDED_OUTLINE, &rules()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(
        manifest["supported_profile"]["outline"],
        "one closed loop of Edge.Cuts shapes, with curves flattened within board max_error, and the loops inside it as keep-outs"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rounded_outline.native-kicad-10.dsn"
    );
    // Independent circles and counts from KiCad's native export, not the flattener.
    for points in [boundary_points(&export.dsn), boundary_points(native)] {
        assert_eq!(points.first(), points.last());
        for (center, radius, expected_segments) in [
            ((128_000.0, -32_000.0), 2_000.0, 12),
            ((130_000.0, -70_000.0), 5_000.0, 19),
            ((82_000.0, -68_000.0), 2_000.0, 12),
            ((82_000.0, -32_000.0), 2_000.0, 12),
        ] {
            let radial_error =
                |p: (f64, f64)| ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs();
            let arc_edges = points
                .windows(2)
                .filter(|edge| radial_error(edge[0]) < 5.0 && radial_error(edge[1]) < 5.0)
                .collect::<Vec<_>>();
            assert_eq!(arc_edges.len(), expected_segments, "circle {center:?}");
            for edge in arc_edges {
                assert!(radial_error(edge[0]) <= 5.0);
                assert!(radial_error(edge[1]) <= 5.0);
                let midpoint = ((edge[0].0 + edge[1].0) / 2.0, (edge[0].1 + edge[1].1) / 2.0);
                assert!(radial_error(midpoint) <= 5.0, "chord {edge:?}");
            }
        }
    }
}

/// An arc's `start`, `mid` or `end` as the DSN's micrometres, `y` up, unrounded.
fn point_um_f64(arc: &SexpNode, tag: &str) -> Result<(f64, f64)> {
    let point = arc.find(tag).with_context(|| format!("missing '{tag}'"))?;
    Ok((
        point.get_f64(1).context("x")? * UM_PER_MM,
        -point.get_f64(2).context("y")? * UM_PER_MM,
    ))
}

#[test]
fn outline_arc_flattening_respects_tolerance_in_both_directions() {
    let tree = parse_sexp(ROUNDED_OUTLINE).unwrap();
    for arc in tree.find_all("gr_arc") {
        let start = point_um_f64(arc, "start").unwrap();
        let mid = point_um_f64(arc, "mid").unwrap();
        let end = point_um_f64(arc, "end").unwrap();
        for (start, end) in [(start, end), (end, start)] {
            let points = outline_arc_points(start, mid, end, 5.0).unwrap();
            assert_eq!(
                points.first(),
                Some(&(start.0.round() as i64, start.1.round() as i64))
            );
            assert_eq!(
                points.last(),
                Some(&(end.0.round() as i64, end.1.round() as i64))
            );
            let distance = points
                .windows(2)
                .map(|edge| {
                    point_segment_distance(
                        mid,
                        (edge[0].0 as f64, edge[0].1 as f64),
                        (edge[1].0 as f64, edge[1].1 as f64),
                    )
                })
                .fold(f64::INFINITY, f64::min);
            assert!(distance <= 5.0, "arc misses its midpoint by {distance} um");
        }
    }
}

const D_OUTLINE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_d_outline.kicad_pcb");
const D_OUTLINE_ARC: &str = "(gr_arc\n\t\t(start 90 25)\n\t\t(mid 115 50)\n\t\t(end 90 75)";

#[test]
fn exporter_accepts_a_two_edge_d_shaped_outline() {
    let export = export_dsn(Path::new("board.kicad_pcb"), D_OUTLINE, &rules()).unwrap();
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_d_outline.native-kicad-10.dsn"
    );
    // KiCad's native export splits the 25 mm half circle into 80 chords.
    // The Rust flattener keeps each chord within max_error minus the DSN
    // grid allowance, which needs 85 at this radius (the small corners of
    // the rounded fixture happen to give equal counts).
    let (center, radius) = ((90_000.0, -50_000.0), 25_000.0);
    let radial_error = |p: (f64, f64)| ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs();
    for (points, expected_chords) in [
        (boundary_points(&export.dsn), 85),
        (boundary_points(native), 80),
    ] {
        assert_eq!(points.first(), points.last());
        let (arc_edges, straight_edges): (Vec<_>, Vec<_>) = points.windows(2).partition(|edge| {
            let midpoint = ((edge[0].0 + edge[1].0) / 2.0, (edge[0].1 + edge[1].1) / 2.0);
            radial_error(midpoint) <= 5.0
        });
        assert_eq!(arc_edges.len(), expected_chords);
        for edge in arc_edges {
            assert!(radial_error(edge[0]) <= 5.0, "chord {edge:?}");
            assert!(radial_error(edge[1]) <= 5.0, "chord {edge:?}");
            // The half circle bulges through (115, 50), not to x < 90 mm.
            assert!(edge.iter().all(|p| p.0 >= 89_999.5), "chord {edge:?}");
        }
        // The straight edge is the line x = 90 mm from y = 25 mm to 75 mm.
        assert_eq!(straight_edges.len(), 1);
        let line = straight_edges[0];
        assert!(line.iter().all(|p| (p.0 - 90_000.0).abs() < 0.5));
        assert!(((line[0].1 - line[1].1).abs() - 50_000.0).abs() < 0.5);
    }
}

#[test]
fn two_edge_outlines_without_area_are_refused() {
    let two_lines = D_OUTLINE.replace(
        D_OUTLINE_ARC,
        "(gr_line\n\t\t(start 90 75)\n\t\t(end 90 25)",
    );
    let same_arc_twice = D_OUTLINE.replace(
        "(gr_line\n\t\t(start 90 25)\n\t\t(end 90 75)",
        D_OUTLINE_ARC,
    );
    for (source, message) in [
        (two_lines, "fewer than three distinct points"),
        (same_arc_twice, "enclose no area"),
    ] {
        assert_ne!(source, D_OUTLINE);
        let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules()).unwrap_err();
        assert!(!error.is::<NativeExportOnly>(), "{error:#}");
        assert!(error.to_string().contains(message), "{error:#}");
    }
}

#[test]
fn board_without_edge_cuts_is_refused() {
    let source = D_OUTLINE.replace("(layer \"Edge.Cuts\")", "(layer \"F.SilkS\")");
    assert_ne!(source, D_OUTLINE);
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("no Edge.Cuts shapes"), "{error}");
}

#[test]
fn multiple_outline_loops_are_refused() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_multiple_outline_loops.kicad_pcb"
    );
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
    assert!(error.is::<NativeExportOnly>(), "{error:#}");
    assert!(
        error.to_string().contains("more than one loop"),
        "{error:#}"
    );
}

/// A board of `copperpour-sexp`'s `footprint_outline_kicad10` set, saved by KiCad
/// 10.0.8, none of whose Edge.Cuts is the board's own.
fn footprint_outline_board(name: &str) -> &'static str {
    macro_rules! boards {
        ($($name:literal),*) => {
            match name {
                $($name => include_str!(concat!(
                    "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/",
                    $name,
                    ".kicad_pcb"
                )),)*
                _ => panic!("no footprint_outline_kicad10 board {name}"),
            }
        };
    }
    boards!(
        "card_edge",
        "card_edge_hole",
        "curve_outline",
        "gap_outline",
        "mech1",
        "mech1_back",
        "mech1_rotated",
        "open_outline",
        "rounded_rect",
        "short_segment",
        "slot_across_pad",
        "slot_back",
        "slot_in_pad",
        "slot_only",
        "split_outline",
        "two_slots_only"
    )
}

/// Corners of a box a README gives in millimetres, y down, as the DSN's
/// micrometres, y up: (min x, min y, max x, max y).
fn dsn_box_um(x0: f64, y0: f64, x1: f64, y1: f64) -> (f64, f64, f64, f64) {
    (x0 * 1000.0, -y1 * 1000.0, x1 * 1000.0, -y0 * 1000.0)
}

fn bounds_um(points: impl IntoIterator<Item = (i64, i64)>) -> (f64, f64, f64, f64) {
    points.into_iter().fold(
        (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
        |(x0, y0, x1, y1), (x, y)| {
            (
                x0.min(x as f64),
                y0.min(y as f64),
                x1.max(x as f64),
                y1.max(y as f64),
            )
        },
    )
}

fn assert_box_um(actual: (f64, f64, f64, f64), expected: (f64, f64, f64, f64), tolerance: f64) {
    for (a, e) in [
        (actual.0, expected.0),
        (actual.1, expected.1),
        (actual.2, expected.2),
        (actual.3, expected.3),
    ] {
        assert!(
            (a - e).abs() <= tolerance,
            "{actual:?} against {expected:?}"
        );
    }
}

/// The boundary the Rust writer builds from `source`, reading 5 um for `max_error`.
fn boundary_of(source: &str) -> Result<outline::Boundary> {
    outline::board_boundary(&parse_sexp(source).unwrap(), || Ok(5.0))
}

fn refusal(source: &str) -> String {
    format!("{:#}", boundary_of(source).unwrap_err())
}

/// Asserts the outline's box and the box of each hole, in any order, to `tolerance`.
fn assert_boundary_boxes(
    boundary: &outline::Boundary,
    outline: (f64, f64, f64, f64),
    holes: &[(f64, f64, f64, f64)],
    tolerance: f64,
    name: &str,
) {
    assert_eq!(
        boundary.outline.first(),
        boundary.outline.last(),
        "{name}: outline closes"
    );
    assert_box_um(
        bounds_um(boundary.outline.iter().copied()),
        outline,
        tolerance,
    );
    assert_eq!(boundary.holes.len(), holes.len(), "{name}: holes");
    let mut unmatched: Vec<_> = holes.to_vec();
    for hole in &boundary.holes {
        let actual = bounds_um(hole.iter().copied());
        let found = unmatched.iter().position(|expected| {
            [
                (actual.0, expected.0),
                (actual.1, expected.1),
                (actual.2, expected.2),
                (actual.3, expected.3),
            ]
            .iter()
            .all(|(a, e)| (a - e).abs() <= tolerance)
        });
        let index = found.unwrap_or_else(|| panic!("{name}: hole {actual:?} in {unmatched:?}"));
        unmatched.remove(index);
    }
}

/// The outlines and holes `BOARD::GetBoardPolygonOutlines` builds in KiCad 10.0.8, from
/// the README of the `footprint_outline_kicad10` set. The Rust writer flattens arcs
/// within 5 um, so a box agrees with the exact one to 6.
#[test]
fn footprint_outlines_give_the_outline_and_holes_kicad_builds() {
    let mech1_cutout = dsn_box_um(67.875, 111.3335, 92.125, 118.6665);
    let slot1 = dsn_box_um(137.0, 69.0, 143.0, 71.0);
    for (name, outline, holes) in [
        (
            "mech1",
            dsn_box_um(30.0, 50.0, 170.0, 150.0),
            vec![mech1_cutout, slot1],
        ),
        (
            "mech1_rotated",
            dsn_box_um(15.476298, 22.796806, 184.523702, 177.203194),
            vec![dsn_box_um(78.21171, 114.118624, 102.147274, 131.862137)],
        ),
        (
            "mech1_back",
            dsn_box_um(15.476298, 22.796806, 184.523701, 177.203193),
            vec![dsn_box_um(97.852725, 114.118624, 121.788291, 131.862136)],
        ),
        (
            "short_segment",
            dsn_box_um(30.0, 50.0, 170.0, 150.0),
            vec![mech1_cutout],
        ),
        ("card_edge", dsn_box_um(80.0, 85.0, 120.0, 115.0), vec![]),
        (
            "card_edge_hole",
            dsn_box_um(80.0, 85.0, 120.0, 115.0),
            vec![dsn_box_um(97.0, 91.0, 103.0, 93.0)],
        ),
        (
            "split_outline",
            dsn_box_um(80.0, 85.0, 120.0, 115.0),
            vec![dsn_box_um(95.0, 98.0, 105.0, 102.0)],
        ),
        (
            "curve_outline",
            dsn_box_um(86.251671, 90.0, 110.0, 110.0),
            vec![],
        ),
        ("rounded_rect", dsn_box_um(85.0, 80.0, 115.0, 120.0), vec![]),
        ("slot_in_pad", dsn_box_um(101.0, 99.5, 102.5, 100.5), vec![]),
        (
            "slot_across_pad",
            dsn_box_um(95.0, 100.5, 105.0, 101.0),
            vec![],
        ),
    ] {
        let boundary = boundary_of(footprint_outline_board(name)).unwrap();
        assert_boundary_boxes(&boundary, outline, &holes, 6.0, name);
    }
}

/// `open_outline` lacks a side and `gap_outline`'s cut-out stops 0.02 mm short of an
/// arc, past KiCad's 0.01 mm tolerance: KiCad builds no outline from either.
#[test]
fn footprint_outlines_that_do_not_join_are_refused() {
    for name in ["open_outline", "gap_outline"] {
        let error = refusal(footprint_outline_board(name));
        assert!(error.contains("degree"), "{name}: {error}");
    }
}

/// A footprint's closed loop with a pad outside it, or two outlines, is KiCad's hole, and
/// with nothing else drawn KiCad builds no outline.
#[test]
fn footprints_that_draw_only_cutouts_leave_no_outline() {
    for name in ["slot_only", "slot_back", "two_slots_only"] {
        let error = refusal(footprint_outline_board(name));
        assert!(
            error.contains("no Edge.Cuts shapes") && error.contains("cut-outs"),
            "{name}: {error}"
        );
    }
}

/// `mech1_rotated`'s cut-out stops 0.005 mm short of an arc and `short_segment` has a
/// 0.004 mm segment: both are inside KiCad's 0.01 mm chaining epsilon, and KiCad builds
/// the outline and the hole.
#[test]
fn ends_within_the_chaining_epsilon_join() {
    for name in ["mech1_rotated", "short_segment"] {
        let boundary = boundary_of(footprint_outline_board(name)).unwrap();
        assert_eq!(boundary.holes.len(), 1, "{name}");
    }
}

fn edge_cuts_shape(tag: &str, points: &str) -> String {
    format!("(fp_{tag} {points} (stroke (width 0.05) (type default)) (layer \"Edge.Cuts\"))")
}

/// A footprint `STUB1` with the given placement and body, as board text.
fn stub_footprint(placement: &str, body: &str) -> String {
    format!(
        "(footprint \"fixture:STUB\" (layer \"F.Cu\") \
         (uuid \"99999999-9999-4999-8999-999999999999\") {placement} \
         (property \"Reference\" \"STUB1\" (at 0 0 0) (layer \"F.SilkS\")) {body})"
    )
}

/// A board of nothing but `footprint`.
fn board_of(footprint: &str) -> String {
    format!("(kicad_pcb (version 20260206) {footprint})")
}

/// KiCad chains a footprint's Edge.Cuts with the board's own whether or not the board's
/// close by themselves (`convert_shape_list_to_polygon.cpp:1369-1388`), so one open line
/// beside a closed board is a loose end.
#[test]
fn a_footprint_edge_beside_a_closed_board_is_chained_with_it() {
    let stub = stub_footprint(
        "(at 100 60 90)",
        &edge_cuts_shape("line", "(start 0 0) (end 5 0)"),
    );
    let source = TWO_RESISTORS.replacen("(gr_line", &format!("{stub}\n\t(gr_line"), 1);
    assert_ne!(source, TWO_RESISTORS);
    let error = refusal(&source);
    assert!(error.contains("degree"), "{error}");
}

/// The board's four lines and SLOT1's closed rectangle, with a pad outside each end of it.
#[test]
fn a_footprint_loop_with_a_pad_outside_it_is_a_hole() {
    let boundary = boundary_of(FOOTPRINT_OUTLINE_SLOT).unwrap();
    assert_boundary_boxes(
        &boundary,
        dsn_box_um(80.0, 30.0, 130.0, 70.0),
        &[dsn_box_um(102.0, 59.0, 108.0, 61.0)],
        0.5,
        "slot",
    );
}

/// The slot board without its four board lines: the loop is a hole and nothing is left
/// to be the outline, as in KiCad.
#[test]
fn a_footprint_loop_with_a_pad_outside_it_is_not_the_outline() {
    let source = FOOTPRINT_OUTLINE_SLOT.replace("(gr_line", "(zz_line");
    assert_ne!(source, FOOTPRINT_OUTLINE_SLOT);
    let error = refusal(&source);
    assert!(error.contains("no Edge.Cuts shapes"), "{error}");
}

#[test]
fn a_footprint_loop_with_its_pads_inside_it_is_the_outline() {
    // The same loop with both pads moved inside it: no pad is outside, so the loop
    // stays in contention and, with nothing else drawn, is the outline.
    let source = FOOTPRINT_OUTLINE_SLOT
        .replace("(gr_line", "(zz_line")
        .replace("(at -5 0)", "(at -1 0)")
        .replace("(at 5 0)", "(at 1 0)");
    let boundary = boundary_of(&source).unwrap();
    assert_boundary_boxes(
        &boundary,
        dsn_box_um(102.0, 59.0, 108.0, 61.0),
        &[],
        0.5,
        "pads inside",
    );
}

/// `isCopperOutside` intersects the pad's copper with the loop, not its centre
/// (`convert_shape_list_to_polygon.cpp:122-155`): a pad whose centre is outside the loop
/// but whose copper reaches into it, and a loop across a pad, are not cut-outs.
#[test]
fn a_pad_is_outside_a_loop_by_its_copper_not_its_centre() {
    for (name, expected) in [
        ("slot_in_pad", dsn_box_um(101.0, 99.5, 102.5, 100.5)),
        ("slot_across_pad", dsn_box_um(95.0, 100.5, 105.0, 101.0)),
    ] {
        let boundary = boundary_of(footprint_outline_board(name)).unwrap();
        assert_boundary_boxes(&boundary, expected, &[], 0.5, name);
    }
}

/// SLOT1's pads are 1 mm squares, 2 mm clear of the loop's ends. Moved so that pad 2
/// reaches 1 um into the loop it is not outside it; 1 um short of it, it is.
#[test]
fn a_pad_that_overlaps_a_footprint_loop_by_a_micrometre_is_not_outside_it() {
    let boundary = |at: &str| {
        let source = FOOTPRINT_OUTLINE_SLOT
            .replace("(gr_line", "(zz_line")
            .replace("(at -5 0)", "(at -1 0)")
            .replace("(at 5 0)", at);
        boundary_of(&source)
    };
    assert_eq!(boundary("(at 3.499 0)").unwrap().holes.len(), 0);
    let error = boundary("(at 3.501 0)").unwrap_err().to_string();
    assert!(error.contains("no Edge.Cuts shapes"), "{error}");
}

/// Where KiCad flattens a curve, it reads the saved project's `max_error` and no sooner:
/// straight edges read none, and neither does a board with no curve beside a footprint's.
#[test]
fn arc_tolerance_is_read_only_when_a_curve_is_flattened() {
    let calls = std::cell::Cell::new(0);
    let boundary = |source: &str| {
        outline::board_boundary(&parse_sexp(source).unwrap(), || {
            calls.set(calls.get() + 1);
            Ok(5.0)
        })
    };
    // card_edge's loop is lines: no tolerance is needed.
    boundary(footprint_outline_board("card_edge")).unwrap();
    assert_eq!(calls.get(), 0);
    // MECH1 draws arcs: the tolerance is read, once, for all of them.
    boundary(footprint_outline_board("mech1_rotated")).unwrap();
    assert_eq!(calls.get(), 1);
}

/// A footprint's arc is flattened with the project's `max_error`, so a malformed one is
/// refused where only a footprint draws an arc.
#[test]
fn a_footprint_arc_reads_the_project_max_error() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("board.kicad_pcb");
    std::fs::write(
        board_path.with_extension("kicad_pro"),
        r#"{"board":{"design_settings":{"rules":{"max_error":"bad"}}}}"#,
    )
    .unwrap();
    let tree = parse_sexp(footprint_outline_board("mech1_rotated")).unwrap();
    let error = outline::board_boundary(&tree, || outline::project_arc_error_um(&board_path))
        .unwrap_err()
        .to_string();
    assert!(error.contains("max_error is not a number"), "{error}");
}

/// KiCad never writes a footprint on Edge.Cuts without a placement.
#[test]
fn a_footprint_edge_without_a_placement_is_refused() {
    let source = board_of(&stub_footprint(
        "",
        &edge_cuts_shape("line", "(start 0 0) (end 5 0)"),
    ));
    assert!(
        refusal(&source).contains("draws Edge.Cuts"),
        "{}",
        refusal(&source)
    );
}

/// KiCad never writes a placement coordinate that is not a number.
#[test]
fn a_footprint_edge_with_a_malformed_placement_is_refused() {
    let source = board_of(&stub_footprint(
        "(at 100 abc)",
        &edge_cuts_shape("line", "(start 0 0) (end 5 0)"),
    ));
    assert!(
        refusal(&source).contains("draws Edge.Cuts"),
        "{}",
        refusal(&source)
    );
}

/// KiCad 10.0.8 writes no `(transform ...)` placement, and nothing shows which way
/// a newer one turns its shapes.
#[test]
fn a_footprint_edge_with_a_transform_placement_is_refused() {
    let source = board_of(&stub_footprint(
        "(transform (translate 100 60) (rotate 0) (scale 1 1))",
        &edge_cuts_shape("line", "(start 0 0) (end 5 0)"),
    ));
    assert!(
        refusal(&source).contains("transform"),
        "{}",
        refusal(&source)
    );
}

/// KiCad always writes `start` and `end` on a line or arc and `mid` on an arc.
#[test]
fn a_footprint_edge_missing_a_point_is_refused() {
    for (tag, points, missing) in [
        ("line", "(end 5 0)", "start"),
        ("line", "(start 0 0)", "end"),
        ("arc", "(start 0 0) (end 2 0)", "mid"),
    ] {
        let source = board_of(&stub_footprint(
            "(at 100 60)",
            &edge_cuts_shape(tag, points),
        ));
        let error = refusal(&source);
        assert!(error.contains(&format!("has no {missing}")), "{error}");
    }
}

/// KiCad always writes a finite number for a coordinate.
#[test]
fn a_footprint_edge_coordinate_that_is_not_a_number_is_refused() {
    for coordinate in ["abc", "nan"] {
        let source = board_of(&stub_footprint(
            "(at 100 60)",
            &edge_cuts_shape("line", &format!("(start 0 {coordinate}) (end 5 0)")),
        ));
        let error = refusal(&source);
        assert!(
            error.contains("Edge.Cuts line start")
                && (error.contains("missing") || error.contains("not finite")),
            "{coordinate}: {error}"
        );
    }
}

/// KiCad writes `(at ...)` on every pad.
#[test]
fn a_pad_without_a_position_on_a_footprint_loop_is_refused() {
    let square = [
        ("(start 0 0)", "(end 4 0)"),
        ("(start 4 0)", "(end 4 4)"),
        ("(start 4 4)", "(end 0 4)"),
        ("(start 0 4)", "(end 0 0)"),
    ]
    .map(|(start, end)| edge_cuts_shape("line", &format!("{start} {end}")))
    .join(" ");
    let source = board_of(&stub_footprint(
        "(at 100 60)",
        &format!("{square} (pad \"1\" smd rect (size 1 1))"),
    ));
    let error = refusal(&source);
    assert!(error.contains("has no (at"), "{error}");
}

/// A coordinate beyond the range a board holds (KiCad never writes one this large): the
/// limit is 2^60 nm, so that turning a point and adding a position cannot overflow.
#[test]
fn footprint_coordinates_beyond_the_range_are_refused() {
    let at = |x: &str| {
        footprint_outline_board("mech1_rotated").replacen(
            "(at 100 100 30)",
            &format!("(at {x} 100 30)"),
            1,
        )
    };
    for x in ["1e300", "1.2e12", "-1.2e12"] {
        let error = refusal(&at(x));
        assert!(
            error.contains("outside the supported coordinate range"),
            "{x}: {error}"
        );
    }
    // 1e12 mm is 10^18 nm, inside the limit.
    boundary_of(&at("1e12")).unwrap();
}

const FOOTPRINT_OUTLINE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_footprint_outline.kicad_pcb");
const FOOTPRINT_OUTLINE_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_footprint_outline.native-kicad-10.dsn"
);
const FOOTPRINT_OUTLINE_SLOT: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_slot.kicad_pcb"
);
const FOOTPRINT_OUTLINE_SLOT_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_slot.native-kicad-10.dsn"
);
const FOOTPRINT_OUTLINE_HALF_UM: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_half_um.kicad_pcb"
);
const FOOTPRINT_OUTLINE_HALF_UM_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_half_um.native-kicad-10.dsn"
);

/// The Rust boundary of a board of the `specctra_footprint_outline` kind, against
/// KiCad's own export of it: three board lines and TAB1's two lines and arc.
fn assert_tongue_boundary(source: &str, native: &str) {
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let ours = boundary_points(&export.dsn);
    let native = boundary_points(native);
    assert_eq!(ours.first(), ours.last());
    assert_eq!(native.first(), native.last());
    // TAB1's bulge is a half circle of 6 mm about (130, 50) mm, its footprint's
    // position. Each export keeps every vertex and chord midpoint within 5 um of
    // it, and shares every other vertex (the corners) with the other to 1 um.
    let (center, radius) = ((130_000.0, -50_000.0), 6_000.0);
    let distance = |p: (f64, f64)| (p.0 - center.0).hypot(p.1 - center.1);
    let corners = |points: &[(f64, f64)]| -> Vec<(f64, f64)> {
        points
            .iter()
            .copied()
            .filter(|&p| distance(p) > radius + 100.0)
            .collect()
    };
    for points in [&ours, &native] {
        let arc: Vec<_> = points
            .iter()
            .copied()
            .filter(|&p| distance(p) <= radius + 100.0)
            .collect();
        assert!(arc.len() >= 20, "{} arc vertices", arc.len());
        for p in &arc {
            assert!((distance(*p) - radius).abs() <= 5.0, "vertex {p:?}");
        }
        for edge in arc.windows(2) {
            let mid = ((edge[0].0 + edge[1].0) / 2.0, (edge[0].1 + edge[1].1) / 2.0);
            assert!((distance(mid) - radius).abs() <= 5.0, "chord {edge:?}");
        }
    }
    // The same half of the circle: the arcs' vertices average to within 0.5 mm
    // of each other (the two halves' averages are 7.6 mm apart).
    let mean = |points: &[(f64, f64)]| {
        let arc: Vec<_> = points
            .iter()
            .filter(|&&p| distance(p) <= radius + 100.0)
            .collect();
        let n = arc.len() as f64;
        (
            arc.iter().map(|p| p.0).sum::<f64>() / n,
            arc.iter().map(|p| p.1).sum::<f64>() / n,
        )
    };
    let (ours_mean, native_mean) = (mean(&ours), mean(&native));
    assert!((ours_mean.0 - native_mean.0).hypot(ours_mean.1 - native_mean.1) <= 500.0);
    let (ours_corners, native_corners) = (corners(&ours), corners(&native));
    assert_eq!(ours_corners.len(), native_corners.len());
    for corner in &ours_corners {
        assert!(
            native_corners
                .iter()
                .any(|n| (n.0 - corner.0).hypot(n.1 - corner.1) <= 1.0),
            "corner {corner:?}"
        );
    }
    // The three board edges and TAB1's two lines are the straight ones.
    let straight = |points: &[(f64, f64)]| {
        points
            .windows(2)
            .filter(|edge| (edge[1].0 - edge[0].0).hypot(edge[1].1 - edge[0].1) > 5_000.0)
            .count()
    };
    assert_eq!(straight(&ours), 5);
    assert_eq!(straight(&native), 5);
}

#[test]
fn exporter_reads_an_outline_a_footprint_helps_draw() {
    // TAB1, flipped to the back and turned 30 degrees, and three board lines make
    // one loop; KiCad's own export of the board is the oracle.
    assert_tongue_boundary(FOOTPRINT_OUTLINE, FOOTPRINT_OUTLINE_NATIVE);
}

#[test]
fn a_board_end_and_a_footprint_end_on_a_half_micrometre_join() {
    // The same board with TAB1 moved a few nanometres until its upper end lies on
    // a half micrometre (the generator searches for one) where the board's own
    // rounding, of the millimetres its line is written in, and rounding the
    // nanometres of the footprint's end disagree. Both ends must round alike.
    assert_tongue_boundary(FOOTPRINT_OUTLINE_HALF_UM, FOOTPRINT_OUTLINE_HALF_UM_NATIVE);
}

/// The `(keepout "" (polygon signal 0 ...))` polygons of a DSN, each as its layer and
/// points, the closing point last.
fn keepout_polygons(dsn: &str) -> Vec<(String, Vec<(f64, f64)>)> {
    let tree = parse_dsn_sexp(dsn).unwrap();
    tree.find("structure")
        .unwrap()
        .find_all("keepout")
        .into_iter()
        .filter_map(|keepout| keepout.find("polygon"))
        .map(|polygon| {
            let children = polygon.children().unwrap();
            let points = children[3..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    (
                        pair[0].as_str().unwrap().parse().unwrap(),
                        pair[1].as_str().unwrap().parse().unwrap(),
                    )
                })
                .collect();
            (children[1].as_str().unwrap().to_string(), points)
        })
        .collect()
}

/// A closed loop's distinct vertices, whichever one it starts from.
fn loop_vertices(points: &[(f64, f64)]) -> Vec<(i64, i64)> {
    assert_eq!(points.first(), points.last());
    let mut vertices: Vec<_> = points[1..]
        .iter()
        .map(|p| (p.0.round() as i64, p.1.round() as i64))
        .collect();
    vertices.sort_unstable();
    vertices
}

#[test]
fn a_footprint_slot_is_written_as_a_keepout_beside_the_boundary() {
    // KiCad leaves SLOT1's rectangle out of the boundary and writes it as a keep-out
    // (`specctra_export.cpp:1040-1061`, called from `:1167`); the Rust writer does the same.
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        FOOTPRINT_OUTLINE_SLOT,
        &rules(),
    )
    .unwrap();
    for dsn in [export.dsn.as_str(), FOOTPRINT_OUTLINE_SLOT_NATIVE] {
        let rectangle = boundary_points(dsn);
        assert_eq!(rectangle.len(), 5);
        assert_box_um(
            bounds_um(rectangle.iter().map(|p| (p.0 as i64, p.1 as i64))),
            dsn_box_um(80.0, 30.0, 130.0, 70.0),
            0.5,
        );
    }
    let ours = keepout_polygons(&export.dsn);
    let native = keepout_polygons(FOOTPRINT_OUTLINE_SLOT_NATIVE);
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0].0, "signal");
    assert_eq!(native.len(), 1);
    assert_eq!(native[0].0, "signal");
    assert_eq!(loop_vertices(&ours[0].1), loop_vertices(&native[0].1));
}

/// A board of the `specctra_outline_*` set, saved by KiCad 10.0.8, with KiCad's own DSN of
/// it (see `specctra_footprint_outline.README.md`).
fn outline_board(name: &str) -> (&'static str, &'static str) {
    macro_rules! boards {
        ($($name:literal),*) => {
            match name {
                $($name => (
                    include_str!(concat!(
                        "../../../copperpour-core/tests/fixtures/specctra_outline_",
                        $name,
                        ".kicad_pcb"
                    )),
                    include_str!(concat!(
                        "../../../copperpour-core/tests/fixtures/specctra_outline_",
                        $name,
                        ".native-kicad-10.dsn"
                    )),
                ),)*
                _ => panic!("no specctra_outline board {name}"),
            }
        };
    }
    boards!(
        "back_turned",
        "bowtie",
        "circle",
        "crossing",
        "curve",
        "footprint_bridge",
        "footprint_holes",
        "front_inner_back",
        "gap_at_epsilon",
        "gap_inside",
        "holes",
        "pad_offset",
        "polygon",
        "rect",
        "rounded_rect",
        "stray_line",
        "text",
        "touching",
        "trapezoid",
        "turned_footprints"
    )
}

fn polyline_distance(point: (f64, f64), polyline: &[(f64, f64)]) -> f64 {
    polyline
        .windows(2)
        .map(|edge| point_segment_distance(point, edge[0], edge[1]))
        .fold(f64::INFINITY, f64::min)
}

/// Whether two closed loops, given with the first point repeated, run within `tolerance`
/// of each other: every vertex of either lies that near the other's edges.
fn loops_agree(a: &[(f64, f64)], b: &[(f64, f64)], tolerance: f64) -> bool {
    [(a, b), (b, a)].iter().all(|(from, to)| {
        from.iter()
            .all(|&point| polyline_distance(point, to) <= tolerance)
    })
}

/// The Rust export of `name`'s board against KiCad's DSN of it: the boundary and each
/// keep-out run within `tolerance` of KiCad's, one for one. Both flatten a curve within
/// 5 um of it, so two flattenings can lie 10 um apart; a straight edge agrees exactly.
fn assert_matches_kicad(name: &str, tolerance: f64) -> (usize, usize) {
    let (source, native) = outline_board(name);
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let (ours, kicad) = (boundary_points(&export.dsn), boundary_points(native));
    assert!(loops_agree(&ours, &kicad, tolerance), "{name} boundary");
    let (ours, kicad) = (keepout_polygons(&export.dsn), keepout_polygons(native));
    assert_eq!(ours.len(), kicad.len(), "{name} keep-outs");
    let mut unmatched: Vec<_> = kicad.iter().collect();
    for (layer, points) in &ours {
        let found = unmatched
            .iter()
            .position(|(other, polygon)| other == layer && loops_agree(points, polygon, tolerance));
        let index =
            found.unwrap_or_else(|| panic!("{name}: no keep-out of KiCad's near {points:?}"));
        unmatched.remove(index);
    }
    (boundary_points(&export.dsn).len(), ours.len())
}

/// Each shape kind KiCad chains into an outline is read, and the boundary runs where
/// KiCad's own export of the board puts it.
#[test]
fn board_shapes_make_the_boundary_kicad_writes() {
    for name in ["rect", "rounded_rect", "circle", "polygon", "curve"] {
        let (_, keepouts) = assert_matches_kicad(name, 8.0);
        assert_eq!(keepouts, 0, "{name}");
    }
}

/// The straight shapes come out as KiCad writes them, vertex for vertex.
#[test]
fn rectangles_and_polygons_are_written_with_their_corners() {
    let (rect, _) = outline_board("rect");
    let export = export_dsn(Path::new("board.kicad_pcb"), rect, &rules()).unwrap();
    assert_eq!(boundary_points(&export.dsn).len(), 5);
    let (polygon, _) = outline_board("polygon");
    let export = export_dsn(Path::new("board.kicad_pcb"), polygon, &rules()).unwrap();
    assert_eq!(boundary_points(&export.dsn).len(), 6);
}

/// A loop inside the outline, whatever it is drawn with, and each loop of a footprint that
/// draws more than one outline (`holes`: a circle, a polygon, four lines and a rectangle;
/// `footprint_holes`: a rectangle, a circle, a polygon and a line with a Bezier curve;
/// `turned_footprints`: two footprints turned and flipped; `back_turned`: two back-side
/// footprints, a curve and rectangles at 37 and at 90 degrees).
#[test]
fn loops_inside_the_outline_are_written_as_keepouts_kicad_writes() {
    for name in [
        "holes",
        "footprint_holes",
        "turned_footprints",
        "back_turned",
    ] {
        let (_, keepouts) = assert_matches_kicad(name, 8.0);
        assert_eq!(keepouts, 4, "{name}");
    }
}

/// A circle that is a hole is written as a polygon that contains it, as KiCad's lies a few
/// micrometres outside it, where the router keeps clear: every point of the 3 mm circle of
/// `holes` is inside the keep-out, which reaches no further out than `max_error`.
#[test]
fn a_circular_hole_is_covered_by_its_keepout() {
    let (source, _) = outline_board("holes");
    let boundary = boundary_of(source).unwrap();
    let circle = boundary
        .holes
        .iter()
        .find(|hole| hole.len() > 20)
        .expect("the circle's keep-out");
    let (centre, radius) = ((90_000.0_f64, -40_000.0_f64), 3_000.0_f64);
    let inside = |x: f64, y: f64| {
        let mut inside = false;
        for (index, &(x1, y1)) in circle.iter().enumerate() {
            let (x1, y1) = (x1 as f64, y1 as f64);
            let (x2, y2) = circle[(index + 1) % circle.len()];
            let (x2, y2) = (x2 as f64, y2 as f64);
            if (y1 > y) != (y2 > y) && x < x1 + (y - y1) * (x2 - x1) / (y2 - y1) {
                inside = !inside;
            }
        }
        inside
    };
    for step in 0..3600 {
        let angle = std::f64::consts::TAU * f64::from(step) / 3600.0;
        let (x, y) = (
            centre.0 + radius * angle.cos(),
            centre.1 + radius * angle.sin(),
        );
        assert!(
            inside(x, y),
            "({x}, {y}) of the circle is outside the keep-out"
        );
    }
    for &(x, y) in circle {
        let out = (x as f64 - centre.0).hypot(y as f64 - centre.1) - radius;
        assert!(
            (0.0..=5.0).contains(&out),
            "corner ({x}, {y}) is {out} um out"
        );
    }
}

/// A footprint's rounded rectangle, turned off the right angles, is a polygon of arcs in
/// KiCad, which walks them at 1 um whatever the project's `max_error`: `turned_footprints`'
/// ROT1 loop is the keep-out of more than sixty points. The Rust writer walks them at 1 um
/// too, so the two agree to 2 um, and not to the 8 um two flattenings of a curve may differ by.
#[test]
fn a_polygons_arcs_are_walked_at_a_micrometre_as_kicad_walks_them() {
    let (source, native) = outline_board("turned_footprints");
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let rounded = |dsn: &str| {
        let found: Vec<_> = keepout_polygons(dsn)
            .into_iter()
            .map(|(_, points)| points)
            .filter(|points| points.len() > 60)
            .collect();
        assert_eq!(found.len(), 1, "keep-outs of more than sixty points");
        found.into_iter().next().unwrap()
    };
    let (ours, kicad) = (rounded(&export.dsn), rounded(native));
    assert!(
        loops_agree(&ours, &kicad, 2.0),
        "{ours:?} against {kicad:?}"
    );
}

/// The keep-outs are polygons on the `signal` layer, as KiCad writes them.
#[test]
fn hole_keepouts_are_polygons_on_the_signal_layer() {
    let (source, _) = outline_board("holes");
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let keepouts = keepout_polygons(&export.dsn);
    assert_eq!(keepouts.len(), 4);
    assert!(keepouts.iter().all(|(layer, _)| layer == "signal"));
    assert!(export.dsn.contains("(keepout \"\"\n"), "{}", export.dsn);
}

/// The keep-outs of a board's cut-outs come before its rule areas', as KiCad writes them
/// (`specctra_export.cpp`: the outlines' holes at `:1167`, the rule areas from `:1315`).
#[test]
fn hole_keepouts_come_ahead_of_the_rule_areas() {
    let start = RULE_AREAS.find("\t(zone\n").unwrap();
    let end = RULE_AREAS[start + 1..].find("\n\t(zone").unwrap() + start + 1;
    let zone = &RULE_AREAS[start..end];
    assert!(
        zone.contains("wire_block") && zone.trim_end().ends_with(')'),
        "{zone}"
    );
    let closing = FOOTPRINT_OUTLINE_SLOT.rfind(')').unwrap();
    let source = format!(
        "{}\n{zone}\n{}",
        &FOOTPRINT_OUTLINE_SLOT[..closing],
        &FOOTPRINT_OUTLINE_SLOT[closing..]
    );
    let export = native_baseline(&source);
    assert_eq!(export.rule_area_count, 1);
    let tree = parse_dsn_sexp(&export.dsn).unwrap();
    let keepouts: Vec<(String, String)> = tree
        .find("structure")
        .unwrap()
        .children()
        .unwrap()
        .iter()
        .filter(|node| node.head().is_some_and(|head| head.ends_with("keepout")))
        .map(|node| {
            let layer = node
                .find("polygon")
                .unwrap()
                .get(1)
                .unwrap()
                .as_str()
                .unwrap();
            (node.head().unwrap().to_string(), layer.to_string())
        })
        .collect();
    assert_eq!(
        keepouts,
        [
            ("keepout".to_string(), "signal".to_string()),
            ("wire_keepout".to_string(), "F.Cu".to_string())
        ]
    );
}

/// KiCad ignores text on Edge.Cuts, the board's and a footprint's.
#[test]
fn text_on_edge_cuts_is_not_a_shape() {
    let (_, keepouts) = assert_matches_kicad("text", 0.5);
    assert_eq!(keepouts, 0);
}

/// KiCad joins ends 0.01 mm apart or less. A chain closes on a gap up to and including
/// the epsilon (`close_enough`, `convert_shape_list_to_polygon.cpp:85-88`, takes `<=`),
/// but links two shapes only across a gap strictly inside it (the KD-tree radius search,
/// `nanoflann.hpp:417`). So the board whose gap is 0.01 mm closes on it and keeps its
/// corner (its DSN is the closed rectangle's, byte for byte), and the board whose gap is
/// 0.0099 mm links across it, and the top edge's end is a vertex. `gap_outline`
/// (0.02 mm) is refused above.
#[test]
fn a_gap_of_the_chaining_epsilon_or_less_is_joined() {
    let (_, rect_native) = outline_board("rect");
    for name in ["gap_inside", "gap_at_epsilon"] {
        let (source, native) = outline_board(name);
        let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
        assert_eq!(
            loop_vertices(&boundary_points(&export.dsn)),
            loop_vertices(&boundary_points(native)),
            "{name}"
        );
    }
    assert_eq!(
        boundary_points(outline_board("gap_at_epsilon").1),
        boundary_points(rect_native)
    );
    assert_ne!(
        boundary_points(outline_board("gap_inside").1),
        boundary_points(rect_native)
    );
}

/// KiCad keeps a footprint's shapes for the board's outline whenever they make no loop of
/// their own (`BuildBoardPolygonOutlines`, `:1343-1365`). `footprint_bridge`: the top line
/// stops 0.004 mm short of the right one and BRG1 draws a 0.004 mm line across the gap.
/// Alone, the line closes on itself as a loop of two points; with the board's lines it
/// completes the outline, and both its ends are vertices, the corner `gap_inside` drops
/// among them.
#[test]
fn a_footprint_line_that_is_no_loop_alone_completes_the_outline() {
    let (source, native) = outline_board("footprint_bridge");
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    let kicad = loop_vertices(&boundary_points(native));
    assert_eq!(loop_vertices(&boundary_points(&export.dsn)), kicad);
    assert!(kicad.contains(&(129_996, -30_000)) && kicad.contains(&(130_000, -30_000)));
}

/// KiCad finds the bow tie's lines cross (`checkSelfIntersections`) and builds no outline from
/// it; the Rust writer refuses it as it refuses any outline it cannot walk.
#[test]
fn a_self_crossing_outline_is_refused() {
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        outline_board("bowtie").0,
        &rules(),
    )
    .unwrap_err();
    assert!(!error.is::<NativeExportOnly>(), "{error:#}");
    assert!(
        matches!(
            error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Outline(reason)) if reason.contains("intersects itself")
        ),
        "{error:#}"
    );
}

/// Where KiCad draws a boundary when it builds no outline: the bounding box of the
/// Edge.Cuts shapes grown by half the 0.05 mm stroke, with a "Board outline is
/// malformed" warning and no keep-outs. `bowtie` (four lines that cross) and
/// `stray_line` (a box and a 0.004 mm line) both come out so.
#[test]
fn kicad_draws_the_bounding_box_where_it_builds_no_outline() {
    let (x0, y0, x1, y1) = dsn_box_um(79.975, 29.975, 130.025, 70.025);
    for name in ["bowtie", "stray_line"] {
        let native = boundary_points(outline_board(name).1);
        let (nx0, ny0, nx1, ny1) = native.iter().fold(
            (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
            |(a, b, c, d), &(x, y)| (a.min(x), b.min(y), c.max(x), d.max(y)),
        );
        for (found, wanted) in [(nx0, x0), (ny0, y0), (nx1, x1), (ny1, y1)] {
            assert!((found - wanted).abs() <= 0.5, "{name}: {found} vs {wanted}");
        }
        assert!(keepout_polygons(outline_board(name).1).is_empty(), "{name}");
    }
    let error = boundary_of(outline_board("stray_line").0).unwrap_err();
    assert_plain(&error, "bounding box");
}

/// A pad's offset is written inside its `(drill ...)`. `pad_offset`: a 6 x 2 mm loop in a
/// footprint at (150, 60) with a 1 x 1 mm pad at the footprint's origin, offset 8 mm
/// along x. The pad's centre lies outside the loop, so KiCad makes it a cut-out and builds
/// one outline; at its origin the pad lies inside and the loop would be a second outline.
#[test]
fn a_pad_is_outside_its_footprints_loop_by_the_offset_in_its_drill() {
    let (source, native) = outline_board("pad_offset");
    assert!(keepout_polygons(native).is_empty());
    let (_, keepouts) = assert_matches_kicad("pad_offset", 0.5);
    assert_eq!(keepouts, 0);
    assert!(source.contains("(offset 8 0)"));
    let without = source.replace("(offset 8 0)", "(offset 0 0)");
    let error = boundary_of(&without).unwrap_err();
    assert_native_only(&error, "more than one loop");
}

/// KiCad writes one outline for each of these boards: the first rectangle less the second
/// (`crossing`), and the board less the slot that lies on its edge (`touching`). It cuts
/// them with polygon boolean operations the Rust writer does not have, so it refuses.
#[test]
fn loops_that_cross_or_touch_are_left_to_the_native_exporter() {
    for name in ["crossing", "touching"] {
        let (source, native) = outline_board(name);
        assert!(boundary_points(native).len() >= 5, "{name}");
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
        assert!(error.is::<NativeExportOnly>(), "{name}: {error:#}");
        assert!(error.to_string().contains("polygon"), "{name}: {error:#}");
    }
}

/// A footprint's closed loop with a pad the Rust writer cannot draw against it: KiCad
/// builds the board, with the loop as a hole.
#[test]
fn a_pad_it_cannot_place_against_a_loop_is_left_to_the_native_exporter() {
    for (name, shape) in [("trapezoid", "trapezoid"), ("front_inner_back", "padstack")] {
        let (source, native) = outline_board(name);
        assert_eq!(keepout_polygons(native).len(), 1, "{name}");
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
        assert!(error.is::<NativeExportOnly>(), "{name}: {error:#}");
        assert!(error.to_string().contains(shape), "{name}: {error:#}");
    }
}

/// Freerouting 2.6.0 routed KiCad's DSN of the slot board (`FOOTPRINT_OUTLINE_SLOT`,
/// SLOT1's rectangle a keep-out). The strict import plans that session against the
/// manifest of the Rust export of the board with that DSN adopted.
#[test]
fn a_session_for_a_board_with_a_hole_is_planned() {
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_slot.native-kicad-10.freerouting-2.6.0.ses"
    );
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("slot.kicad_pcb");
    std::fs::write(&board, FOOTPRINT_OUTLINE_SLOT).unwrap();
    let adopted = adopt_native_dsn(
        export_dsn(&board, FOOTPRINT_OUTLINE_SLOT, &native_fixture_rules()).unwrap(),
        FOOTPRINT_OUTLINE_SLOT_NATIVE.to_string(),
    )
    .unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        FOOTPRINT_OUTLINE_SLOT,
        &adopted.manifest,
        ses,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
}

/// Freerouting 2.6.0 routed the Rust writer's own DSN of the slot board, with SLOT1's
/// rectangle a `signal` keep-out. The strict import plans that session against the
/// manifest of the same export.
#[test]
fn a_session_for_the_rust_dsn_of_a_board_with_a_hole_is_planned() {
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_slot.rust.freerouting-2.6.0.ses"
    );
    let dsn = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_footprint_outline_slot.rust.dsn"
    );
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("slot.kicad_pcb");
    std::fs::write(&board, FOOTPRINT_OUTLINE_SLOT).unwrap();
    let export = export_dsn(&board, FOOTPRINT_OUTLINE_SLOT, &native_fixture_rules()).unwrap();
    // The fixture was written by v0.20.0; only the writer's own version may differ.
    let dsn = dsn.replace(
        "(host_version 0.20.0)",
        &format!("(host_version {})", env!("CARGO_PKG_VERSION")),
    );
    assert_eq!(export.dsn, dsn);
    assert_eq!(keepout_polygons(&export.dsn).len(), 1);
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        FOOTPRINT_OUTLINE_SLOT,
        &export.manifest,
        ses,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
}

/// KiCad's DSN of a board with holes is adopted against the Rust export of it: its
/// `signal` keep-outs are board cut-outs, not rule areas.
#[test]
fn kicads_dsn_of_a_board_with_holes_is_adopted() {
    for name in ["holes", "footprint_holes"] {
        let (source, native) = outline_board(name);
        let baseline = export_dsn(
            Path::new("board.kicad_pcb"),
            source,
            &native_fixture_rules(),
        )
        .unwrap();
        let adopted = adopt_native_dsn(baseline, native.to_string()).unwrap();
        assert_eq!(adopted.dsn, native, "{name}");
        assert_eq!(adopted.native_keepouts_dropped, 0, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Boards drawn in the tests: what each branch of the outline reader does with them.
// ---------------------------------------------------------------------------

/// A board `gr_` shape on Edge.Cuts.
fn board_edge(tag: &str, points: &str) -> String {
    format!("(gr_{tag} {points} (stroke (width 0.05) (type default)) (layer \"Edge.Cuts\"))")
}

/// The four lines of a box, as board lines.
fn board_box(x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    [
        (x0, y0, x1, y0),
        (x1, y0, x1, y1),
        (x1, y1, x0, y1),
        (x0, y1, x0, y0),
    ]
    .map(|(a, b, c, d)| board_edge("line", &format!("(start {a} {b}) (end {c} {d})")))
    .join(" ")
}

/// The four lines of a box, as footprint lines.
fn footprint_box(x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    [
        (x0, y0, x1, y0),
        (x1, y0, x1, y1),
        (x1, y1, x0, y1),
        (x0, y1, x0, y0),
    ]
    .map(|(a, b, c, d)| edge_cuts_shape("line", &format!("(start {a} {b}) (end {c} {d})")))
    .join(" ")
}

fn bare_board(body: &str) -> String {
    format!("(kicad_pcb (version 20260206) {body})")
}

/// The Rust boundary of `source`, flattening curves within `error_um`.
fn boundary_within(source: &str, error_um: f64) -> Result<outline::Boundary> {
    outline::board_boundary(&parse_sexp(source).unwrap(), || Ok(error_um))
}

/// An error that only KiCad's native exporter can get past.
fn assert_native_only(error: &anyhow::Error, message: &str) {
    assert!(error.is::<NativeExportOnly>(), "{error:#}");
    assert!(error.to_string().contains(message), "{error:#}");
}

/// An error the native export would not get the board past: KiCad writes the bounding box.
fn assert_plain(error: &anyhow::Error, message: &str) {
    assert!(!error.is::<NativeExportOnly>(), "{error:#}");
    assert!(error.to_string().contains(message), "{error:#}");
}

/// Kept as an edge and refused by name, rather than left out of the DSN (#1901).
#[test]
fn a_kicad_11_ellipse_is_left_to_the_native_exporter() {
    for (source, kind) in [
        (
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse.kicad_pcb"
            ),
            "Edge.Cuts ellipse,",
        ),
        (
            include_str!(
                "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse_arcs.kicad_pcb"
            ),
            "Edge.Cuts ellipse_arc,",
        ),
    ] {
        assert_native_only(&boundary_within(source, 5.0).err().unwrap(), kind);
    }
}

/// KiCad closes a lone Edge.Cuts line of 0.01 mm or less on itself, finds its two
/// segments run over each other and draws the bounding box instead
/// (`convert_shape_list_to_polygon.cpp:927-986`, `:568-577`, `:1390-1420`): a loop of
/// fewer than three points, which the native export would write as that box, so a plain
/// error. KiCad's run shows the 0.004 mm line (`specctra_outline_stray_line`); the other
/// lines are read from the source alone: a line of no length adds no point
/// (`shape_line_chain.h:538-549`), and a line of a few micrometres is a loop of two points
/// as the 4 um one is.
#[test]
fn a_stray_line_of_the_chaining_epsilon_or_less_is_not_a_loop() {
    let outline = board_box(80.0, 30.0, 130.0, 70.0);
    for stray in [
        "(start 100 50) (end 100.004 50)",
        "(start 100 50) (end 100 50)",
        "(start 100 50) (end 100.0004 50)",
        "(start 200 50) (end 200.009 50)",
    ] {
        let source = bare_board(&format!("{outline} {}", board_edge("line", stray)));
        let error = boundary_of(&source).unwrap_err();
        assert_plain(&error, "bounding box");
    }
}

/// A segment of no length adds no point to a chain (`shape_line_chain.h:538-549`), so a
/// chain with one in it is the board without it.
#[test]
fn a_segment_of_no_length_in_a_chain_is_dropped() {
    let source = bare_board(
        &[
            "(start 80 30) (end 130 30)",
            "(start 130 30) (end 130 30)",
            "(start 130 30) (end 130 70)",
            "(start 130 70) (end 80 70)",
            "(start 80 70) (end 80 30)",
        ]
        .map(|points| board_edge("line", points))
        .join(" "),
    );
    let with = boundary_of(&source).unwrap();
    let without = boundary_of(&bare_board(&board_box(80.0, 30.0, 130.0, 70.0))).unwrap();
    assert_eq!(with.outline.len(), without.outline.len());
}

/// An edge of a chain of three or more points whose ends are one micrometre apart or less
/// but not the same is a vertex at the DSN's grid, which the loop walk cannot keep and KiCad
/// builds (`shape_line_chain.h:538-549` keeps a point that differs from the last by any
/// amount): a refusal only KiCad's native export gets past, whether a line, an arc or a
/// polygon's arc, on the board or in a footprint.
#[test]
fn a_segment_under_a_micrometre_in_a_chain_is_left_to_the_native_exporter() {
    let source = bare_board(
        &[
            "(start 80 30) (end 130 30)",
            "(start 130 30) (end 130.0004 30)",
            "(start 130.0004 30) (end 130 70)",
            "(start 130 70) (end 80 70)",
            "(start 80 70) (end 80 30)",
        ]
        .map(|points| board_edge("line", points))
        .join(" "),
    );
    let error = boundary_of(&source).unwrap_err();
    assert_native_only(&error, "shorter than the DSN's micrometre");
    let arc = bare_board(&format!(
        "{} {} {}",
        board_edge("line", "(start 80 30) (end 130 30)"),
        board_edge(
            "arc",
            "(start 130 30) (mid 130.0001 30.0002) (end 130 30.0004)"
        ),
        [
            "(start 130 30.0004) (end 130 70)",
            "(start 130 70) (end 80 70)",
            "(start 80 70) (end 80 30)",
        ]
        .map(|points| board_edge("line", points))
        .join(" ")
    ));
    let error = boundary_of(&arc).unwrap_err();
    assert_native_only(&error, "shorter than the DSN's micrometre");
    let polygon = "(pts (xy 80 30) (arc (start 130 30) (mid 130.0001 30.0002) (end 130 30.0004)) \
                   (xy 130 70) (xy 80 70))";
    let own = bare_board(&board_edge("poly", polygon));
    let footprint = board_of(&stub_footprint(
        "(at 0 0)",
        &edge_cuts_shape("poly", polygon),
    ));
    for (owner, source) in [("board", own), ("footprint", footprint)] {
        let error = boundary_of(&source).unwrap_err();
        assert!(error.is::<NativeExportOnly>(), "{owner}: {error:#}");
        assert!(
            format!("{error:#}").contains("shorter than the DSN's micrometre"),
            "{owner}: {error:#}"
        );
    }
}

/// KiCad builds a polygon or a chain of lines that passes through one vertex twice, as its
/// segments share an end (`seg.cpp:407-413`); the loop walk of the Rust writer needs every
/// vertex once. Before this change the lines were a plain error ("degree 4, expected 2").
#[test]
fn an_outline_through_a_vertex_twice_is_left_to_the_native_exporter() {
    let source = bare_board(&board_edge(
        "poly",
        "(pts (xy 80 30) (xy 105 50) (xy 130 30) (xy 130 70) (xy 105 50) (xy 80 70))",
    ));
    let error = boundary_of(&source).unwrap_err();
    assert_native_only(&error, "passes through vertex");
    let lines = [
        ((80, 30), (105, 50)),
        ((105, 50), (130, 30)),
        ((130, 30), (130, 70)),
        ((130, 70), (105, 50)),
        ((105, 50), (80, 70)),
        ((80, 70), (80, 30)),
    ]
    .map(|((x0, y0), (x1, y1))| board_edge("line", &format!("(start {x0} {y0}) (end {x1} {y1})")))
    .join(" ");
    let error = boundary_of(&bare_board(&lines)).unwrap_err();
    assert_native_only(&error, "passes through vertex");
}

/// KiCad saves a rectangle in a footprint turned off the right angles as a polygon, never as
/// a rectangle, and a rectangle turned by a right angle is a rectangle.
#[test]
fn a_footprint_rectangle_turned_off_the_right_angles_is_refused() {
    let rect = edge_cuts_shape("rect", "(start 0 0) (end 4 4)");
    let error = refusal(&board_of(&stub_footprint("(at 100 60 30)", &rect)));
    assert!(error.contains("turned off the right angles"), "{error}");
    let boundary = boundary_of(&board_of(&stub_footprint("(at 100 60 90)", &rect))).unwrap();
    let bounds = bounds_um(boundary.outline.iter().copied());
    assert_eq!((bounds.2 - bounds.0, bounds.3 - bounds.1), (4000.0, 4000.0));
}

/// A footprint `STUB1` at (100, 60) drawing a 10 x 4 mm loop of lines, with `pad`.
fn loop_with(pad: &str) -> String {
    board_of(&stub_footprint(
        "(at 100 60)",
        &format!("{} {pad}", footprint_box(-5.0, -2.0, 5.0, 2.0)),
    ))
}

/// A pad is outside a footprint's loop when none of its copper meets it, whatever its
/// shape, turn and offset (`isCopperOutside`, `convert_shape_list_to_polygon.cpp:122-155`):
/// with a pad outside the loop is a cut-out and nothing is left to be the outline; with
/// copper in it, it is the outline.
#[test]
fn a_pad_is_outside_a_loop_by_its_shape_turn_and_offset() {
    // (pad, whether it lies outside the 10 x 4 mm loop)
    for (pad, outside) in [
        ("(pad \"1\" smd rect (at 7.1 0) (size 4 1))", true),
        ("(pad \"1\" smd rect (at 6.9 0) (size 4 1))", false),
        ("(pad \"1\" smd circle (at 7.1 0) (size 4 4))", true),
        ("(pad \"1\" smd circle (at 6.9 0) (size 4 4))", false),
        // An oval of equal sides is a circle; of unequal sides it is a slot along its
        // longer side.
        ("(pad \"1\" smd oval (at 7.1 0) (size 4 4))", true),
        ("(pad \"1\" smd oval (at 6.9 0) (size 4 4))", false),
        ("(pad \"1\" smd oval (at 7.1 0) (size 4 1))", true),
        ("(pad \"1\" smd oval (at 6.9 0) (size 4 1))", false),
        ("(pad \"1\" smd oval (at 0 4.1) (size 1 4))", true),
        ("(pad \"1\" smd oval (at 0 3.9) (size 1 4))", false),
        // A square 0.1 mm into the loop's corner, and the same with its corner rounded
        // off, or cut off, away from the loop.
        ("(pad \"1\" smd rect (at 6.9 3.9) (size 4 4))", false),
        (
            "(pad \"1\" smd roundrect (at 6.9 3.9) (size 4 4) (roundrect_rratio 0.5))",
            true,
        ),
        (
            "(pad \"1\" smd roundrect (at 6.9 3.9) (size 4 4) (roundrect_rratio 0.02))",
            false,
        ),
        (
            "(pad \"1\" smd roundrect (at 6.9 3.9) (size 4 4) (roundrect_rratio 0) \
             (chamfer_ratio 0.5) (chamfer top_left))",
            true,
        ),
        (
            "(pad \"1\" smd roundrect (at 6.9 3.9) (size 4 4) (roundrect_rratio 0) \
             (chamfer_ratio 0.5) (chamfer top_right))",
            false,
        ),
        // A pad 1 x 4 mm turned a quarter turn reaches 2 mm along x.
        ("(pad \"1\" smd rect (at 5.6 0) (size 1 4))", true),
        ("(pad \"1\" smd rect (at 5.6 0 90) (size 1 4))", false),
        // The shape's offset, which KiCad writes in the drill, carries copper away.
        ("(pad \"1\" smd rect (at 2 0) (size 1 1))", false),
        (
            "(pad \"1\" smd rect (at 2 0) (size 1 1) (drill (offset 7 0)))",
            true,
        ),
        // The offset turns with the pad (`PAD::ShapePos`, `pad.cpp:1586-1598`): a half turn
        // carries it from x = 9 mm to x = -5 mm, onto the loop's edge.
        (
            "(pad \"1\" smd rect (at 2 0 180) (size 1 1) (drill (offset 7 0)))",
            false,
        ),
        (
            "(pad \"1\" thru_hole circle (at 2 0) (size 1 1) (drill 0.4 (offset 0 5)))",
            true,
        ),
    ] {
        let result = boundary_of(&loop_with(pad));
        if outside {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("no Edge.Cuts shapes") && error.contains("cut-outs"),
                "{pad}: {error}"
            );
        } else {
            let boundary = result.unwrap_or_else(|error| panic!("{pad}: {error:#}"));
            assert_boundary_boxes(
                &boundary,
                dsn_box_um(95.0, 58.0, 105.0, 62.0),
                &[],
                0.5,
                pad,
            );
        }
    }
}

/// A pad of a shape the Rust code does not draw is left to the native exporter.
#[test]
fn a_custom_pad_on_a_footprint_loop_is_left_to_the_native_exporter() {
    let error = boundary_of(&loop_with("(pad \"1\" smd custom (at 7 0) (size 1 1))")).unwrap_err();
    assert_native_only(&error, "custom");
}

/// A pad with a size and no more, or a ratio that is not a number, is not a pad KiCad writes.
#[test]
fn a_pad_without_a_size_or_with_a_ratio_that_is_not_a_number_is_refused() {
    let error = refusal(&loop_with("(pad \"1\" smd rect (at 7 0))"));
    assert!(error.contains("has no size"), "{error}");
    let error = refusal(&loop_with(
        "(pad \"1\" smd roundrect (at 7 0) (size 1 1) (roundrect_rratio nan))",
    ));
    assert!(error.contains("roundrect_rratio"), "{error}");
}

/// A pad that cannot be placed refuses the footprint only where no other pad is outside
/// the loop: with one outside it is a cut-out, whatever the order of the pads.
#[test]
fn a_pad_that_cannot_be_placed_is_ignored_where_another_is_outside() {
    let custom = "(pad \"2\" smd custom (at 0 0) (size 1 1))";
    let outside = "(pad \"1\" smd rect (at 8 0) (size 1 1))";
    for pads in [format!("{custom} {outside}"), format!("{outside} {custom}")] {
        let error = refusal(&loop_with(&pads));
        assert!(error.contains("no Edge.Cuts shapes"), "{error}");
    }
    let inside = "(pad \"1\" smd rect (at 0 0) (size 1 1))";
    for pads in [format!("{custom} {inside}"), format!("{inside} {custom}")] {
        let error = boundary_of(&loop_with(&pads)).unwrap_err();
        assert_native_only(&error, "custom");
    }
}

/// A footprint's slot, a closed loop with a pad outside it, at `at`.
fn slot_at(at: &str) -> String {
    stub_footprint(
        at,
        &format!(
            "{} (pad \"1\" smd rect (at 0 5) (size 1 1))",
            footprint_box(-3.0, -1.0, 3.0, 1.0)
        ),
    )
}

/// KiCad subtracts a footprint's cut-out from the outline: a loop of the board's lying
/// wholly inside the cut-out goes with it, and a cut-out that is outside the outline, or in
/// a hole of it, takes nothing away (`convert_shape_list_to_polygon.cpp:1440-1441`).
#[test]
fn a_cutout_takes_the_board_loops_inside_it_and_none_outside_the_outline() {
    let outline = board_box(80.0, 30.0, 130.0, 70.0);
    let slot_box = dsn_box_um(102.0, 59.0, 108.0, 61.0);
    let board_box_um = dsn_box_um(80.0, 30.0, 130.0, 70.0);
    // A circle of the board's inside the slot is lost to it.
    let source = bare_board(&format!(
        "{outline} {} {}",
        board_edge("circle", "(center 105 60) (end 105.5 60)"),
        slot_at("(at 105 60)")
    ));
    let boundary = boundary_of(&source).unwrap();
    assert_boundary_boxes(&boundary, board_box_um, &[slot_box], 0.5, "masked");
    // A slot outside the outline is not a hole of it.
    let source = bare_board(&format!("{outline} {}", slot_at("(at 200 60)")));
    let boundary = boundary_of(&source).unwrap();
    assert_boundary_boxes(&boundary, board_box_um, &[], 0.5, "outside the outline");
    // A slot in a hole of the outline is in no copper.
    let source = bare_board(&format!(
        "{outline} {} {}",
        board_edge("circle", "(center 105 50) (end 115 50)"),
        slot_at("(at 105 50)")
    ));
    let boundary = boundary_of(&source).unwrap();
    assert_boundary_boxes(
        &boundary,
        board_box_um,
        &[dsn_box_um(95.0, 40.0, 115.0, 60.0)],
        6.0,
        "in a hole",
    );
}

/// The only loop the board draws lies inside a cut-out, so nothing is left to be the outline.
#[test]
fn an_outline_wholly_inside_a_cutout_leaves_no_outline() {
    let source = bare_board(&format!(
        "{} {}",
        board_edge("circle", "(center 105 60) (end 105.5 60)"),
        slot_at("(at 105 60)")
    ));
    let error = refusal(&source);
    assert!(error.contains("leaves no outline"), "{error}");
}

/// A loop in a hole of the outline is a second outline to KiCad's depth rule, which the
/// DSN's one boundary path cannot hold.
#[test]
fn a_loop_inside_a_hole_is_a_second_outline() {
    let source = bare_board(&format!(
        "{} {} {}",
        board_box(80.0, 30.0, 130.0, 70.0),
        board_edge("circle", "(center 105 50) (end 115 50)"),
        board_box(101.0, 46.0, 109.0, 54.0)
    ));
    let error = boundary_of(&source).unwrap_err();
    assert_native_only(&error, "more than one loop");
}

/// Shapes KiCad would take as no outline, or cannot be asked for one.
#[test]
fn degenerate_shapes_are_refused() {
    let rect = |points: &str| bare_board(&board_edge("rect", points));
    let error = boundary_of(&rect("(start 80 30) (end 80 70)")).unwrap_err();
    assert_plain(&error, "has no area");
    let error = boundary_of(&bare_board(&board_edge(
        "poly",
        "(pts (xy 80 30) (xy 130 30))",
    )))
    .unwrap_err();
    assert_plain(&error, "fewer than three");
    let error = refusal(&bare_board(&board_edge(
        "curve",
        "(pts (xy 80 30) (xy 90 40))",
    )));
    assert!(error.contains("has no"), "{error}");
}

/// KiCad always writes the `start`, `mid` and `end` of an arc inside a polygon's points, so
/// no KiCad file holds one without; the board is drawn here.
#[test]
fn a_polygon_arc_missing_a_point_is_refused() {
    for (arc, missing) in [
        ("(arc (mid 95 35) (end 100 30))", "start"),
        ("(arc (start 90 30) (end 100 30))", "mid"),
        ("(arc (start 90 30) (mid 95 35))", "end"),
    ] {
        let polygon = format!("(pts (xy 80 30) {arc} (xy 130 70) (xy 80 70))");
        let error = refusal(&bare_board(&board_edge("poly", &polygon)));
        assert!(
            error.contains(&format!("polygon arc has no {missing}")),
            "{missing}: {error}"
        );
    }
}

/// KiCad never writes a polygon or a curve without its `(pts ...)`, so no KiCad file holds
/// one; the boards are drawn here, with the shape on the board and in a footprint.
#[test]
fn a_polygon_or_curve_without_points_is_refused() {
    for kind in ["poly", "curve"] {
        let own = refusal(&bare_board(&board_edge(kind, "")));
        let footprint = refusal(&board_of(&stub_footprint(
            "(at 100 60)",
            &edge_cuts_shape(kind, ""),
        )));
        for (owner, error) in [("board", own), ("footprint", footprint)] {
            assert!(
                error.contains(&format!("Edge.Cuts {kind} has no pts")),
                "{owner} {kind}: {error}"
            );
        }
    }
}

/// KiCad writes a rectangle's corner radius as a finite number of millimetres, so no KiCad
/// file holds one that is not a number or is beyond the range of the grid; the board is
/// drawn here.
#[test]
fn a_rectangle_radius_that_is_not_a_usable_number_is_refused() {
    for radius in ["abc", "nan", "1e30"] {
        let points = format!("(start 80 30) (end 130 70) (radius {radius})");
        let error = refusal(&bare_board(&board_edge("rect", &points)));
        assert!(
            error.contains("Edge.Cuts rectangle radius"),
            "{radius}: {error}"
        );
    }
}

/// A `max_error` under the DSN's 0.707 um grid allowance cannot bound a curve: a rounded
/// corner, a circle and a Bezier curve each refuse it, on the boards KiCad saved
/// (`rounded_rect`, `circle` and `curve`), the tolerance being the one input those boards
/// do not carry: it comes from the saved project.
#[test]
fn a_max_error_under_the_dsn_grid_is_refused_for_each_curved_shape() {
    for name in ["rounded_rect", "circle", "curve"] {
        let (source, _) = outline_board(name);
        let error = boundary_within(source, 0.5).unwrap_err().to_string();
        assert!(
            error.contains("max_error is smaller than the DSN coordinate resolution"),
            "{name}: {error}"
        );
        assert!(boundary_within(source, 5.0).is_ok(), "{name} at 5 um");
    }
}

/// A corner radius beyond half the shorter side is cut to it, as KiCad's `ROUNDRECT` cuts
/// it (`libs/kimath/src/geometry/roundrect.cpp:60-67`): a 10 x 4 mm rectangle with a 100 mm
/// radius is a stadium inside its own box, not a shape that reaches 100 mm round it.
#[test]
fn a_corner_radius_beyond_half_the_shorter_side_is_cut_to_it() {
    let boundary = boundary_of(&bare_board(&board_edge(
        "rect",
        "(start 80 30) (end 90 34) (radius 100)",
    )))
    .unwrap();
    let (x0, y0, x1, y1) = bounds_um(boundary.outline.iter().copied());
    assert_eq!((x0, x1), (80_000.0, 90_000.0));
    assert_eq!((y0, y1), (-34_000.0, -30_000.0));
    assert!(boundary.outline.len() > 40);
}

/// A polygon and a circle each close alone, a polygon's points run over each other where
/// it crosses itself, and the board's own lines that do are KiCad's bounding box.
#[test]
fn a_polygon_that_crosses_itself_is_refused_as_such() {
    let bowtie = board_edge(
        "poly",
        "(pts (xy 80 30) (xy 130 70) (xy 130 30) (xy 80 70))",
    );
    let error = refusal(&bare_board(&bowtie));
    assert!(error.contains("intersects itself"), "{error}");
}

/// The segments a curve, a circle or a rounded corner is flattened into are capped: a
/// curve of a million kilometres with a micrometre of tolerance would not fit in memory.
#[test]
fn a_curve_that_needs_more_than_the_segment_cap_is_refused() {
    let huge = |shape: String| {
        boundary_within(&bare_board(&shape), 0.8)
            .unwrap_err()
            .to_string()
    };
    let error = huge(board_edge("circle", "(center 0 0) (end 20000000 0)"));
    assert!(error.contains("circle needs more than"), "{error}");
    let error = huge(format!(
        "{} {}",
        board_edge(
            "arc",
            "(start 0 0) (mid 10000000000 10000000000) (end 20000000000 0)"
        ),
        board_edge("line", "(start 20000000000 0) (end 0 0)")
    ));
    assert!(error.contains("arc needs more than"), "{error}");
    let error = huge(board_edge(
        "curve",
        "(pts (xy 0 0) (xy 1000000000 1000000000) (xy 2000000000 -1000000000) (xy 3000000000 0))",
    ));
    assert!(error.contains("curve needs more than"), "{error}");
    let error = huge(board_edge(
        "rect",
        "(start 0 0) (end 100000000 100000000) (radius 50000000)",
    ));
    assert!(error.contains("corner needs more than"), "{error}");
}

/// An outline traced in twenty thousand short lines, and a board of nine hundred holes,
/// are built (the work they take is held by `the_end_grid_looks_at_a_bounded_number_of_ends`
/// and `a_hole_is_tested_only_against_the_outline_segments_that_reach_its_box`).
#[test]
fn a_board_of_many_shapes_is_built() {
    let points: Vec<(f64, f64)> = (0..20_000)
        .map(|index| {
            let angle = std::f64::consts::TAU * f64::from(index) / 20_000.0;
            (
                (100.0 * angle.cos() * 1000.0).round() / 1000.0,
                (100.0 * angle.sin() * 1000.0).round() / 1000.0,
            )
        })
        .collect();
    let lines: Vec<String> = (0..points.len())
        .map(|index| {
            let (a, b) = (points[index], points[(index + 1) % points.len()]);
            board_edge(
                "line",
                &format!("(start {} {}) (end {} {})", a.0, a.1, b.0, b.1),
            )
        })
        .collect();
    let boundary = boundary_of(&bare_board(&lines.join(" "))).unwrap();
    assert_eq!(boundary.outline.len(), 20_001);
    assert!(boundary.holes.is_empty());

    let mut body = board_box(-100.0, -100.0, 100.0, 100.0);
    for row in 0..30 {
        for column in 0..30 {
            let (x, y) = (
                -90.0 + f64::from(column) * 6.0,
                -90.0 + f64::from(row) * 6.0,
            );
            body.push_str(&board_edge(
                "rect",
                &format!("(start {x} {y}) (end {} {})", x + 2.0, y + 2.0),
            ));
        }
    }
    let boundary = boundary_of(&bare_board(&body)).unwrap();
    assert_eq!(boundary.holes.len(), 900);
}

#[test]
fn outline_arc_error_uses_project_max_error_when_available() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("board.kicad_pcb");
    let tree = parse_sexp(ROUNDED_OUTLINE).unwrap();
    let mut project: serde_json::Value = serde_json::from_str(include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rounded_outline.kicad_pro"
    ))
    .unwrap();
    project["board"]["design_settings"]["rules"]["max_error"] = serde_json::json!(0.01);
    std::fs::write(
        board_path.with_extension("kicad_pro"),
        serde_json::to_vec(&project).unwrap(),
    )
    .unwrap();
    assert_eq!(outline::project_arc_error_um(&board_path).unwrap(), 10.0);
    let boundary =
        outline::board_boundary(&tree, || outline::project_arc_error_um(&board_path)).unwrap();
    assert_eq!(boundary.outline.len(), 9 * 3 + 13 + 4 + 1);
}

#[test]
fn malformed_outline_project_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("board.kicad_pcb");
    for (project, expected) in [
        ("{", "parse project"),
        (
            r#"{"board":{"design_settings":{"rules":{"max_error":"bad"}}}}"#,
            "max_error is not a number",
        ),
    ] {
        std::fs::write(board_path.with_extension("kicad_pro"), project).unwrap();
        let error = export_dsn(&board_path, ROUNDED_OUTLINE, &rules())
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

const ROTATED: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rotated_footprints.kicad_pcb");
const ROTATED_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints.native-kicad-10.dsn"
);

/// Each placed pin's `(rotate ...)`, keyed by reference and pin number,
/// with an absent rotate read as 0. Read straight off the S-expression so
/// KiCad's sub-micrometre pin positions (#841) don't stop the comparison.
pub(crate) use super::test_pin_rotations as pin_rotations;

/// A pad's file angle includes its footprint's, and `(place ...)` turns
/// the image again, so a pin's `(rotate ...)` must be the pad's angle
/// within the footprint: what KiCad's own exporter writes (#840).
#[test]
fn rotated_footprint_pins_carry_the_rotation_kicad_writes() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn"
    );
    let baseline = native_baseline(source);

    let expected = [
        ("R1", "1", "12.3457"),
        ("R1", "2", "12.3457"),
        ("R2", "1", "0"),
        ("R2", "2", "0"),
        ("R3", "1", "0"),
        ("R3", "2", "0"),
        ("R4", "1", "90"),
        ("R4", "2", "270"),
    ]
    .into_iter()
    .map(|(reference, pin, rotate)| ((reference.to_string(), pin.to_string()), rotate.to_string()))
    .collect::<BTreeMap<_, _>>();
    assert_eq!(pin_rotations(native), expected);
    assert_eq!(pin_rotations(&baseline.dsn), expected);
}

/// `12.3 - 12.2` is `0.10000000000000142` in f64.
#[test]
fn pin_rotation_drops_float_noise() {
    assert_eq!(pin_rotation(12.3, 12.2), 0.1);
}

#[test]
fn native_dsn_of_rotated_footprints_is_adopted() {
    let adopted = adopt_native_dsn(native_baseline(ROTATED), ROTATED_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, ROTATED_NATIVE);
}

#[test]
fn native_dsn_that_turns_a_pin_is_refused() {
    let native = ROTATED_NATIVE.replacen("(rotate 270) ", "", 1);
    let error = adopt_native_dsn(native_baseline(ROTATED), native)
        .unwrap_err()
        .to_string();
    assert!(error.contains("pin rotation"), "{error}");
}

/// KiCad's stock-header boards, whose J1 pad 1 has a 2 mm circle on
/// `B.Cu` under its 1.7 mm square front (#842).
#[test]
fn per_layer_padstacks_are_refused() {
    for (mode, source) in [
        (
            "front_inner_back",
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"
            ),
        ),
        (
            "custom",
            include_str!(
                "../../../copperpour-core/tests/fixtures/specctra_padstack_custom.kicad_pcb"
            ),
        ),
    ] {
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<ExportRefusal>(),
                Some(ExportRefusal::Profile(reason))
                    if reason.contains(&format!("pad J1-1 has a '{mode}' padstack"))
            ),
            "{error:?}"
        );
    }
}

/// KiCad always writes a mode; a block without one is refused all the same.
#[test]
fn padstack_without_a_mode_is_refused() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_custom.kicad_pcb")
            .replacen("(mode custom)", "", 1);
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("pad J1-1 has a padstack with no mode"),
        "{error}"
    );
}

/// The same board with no padstack block, as KiCad saves a normal pad.
#[test]
fn stock_header_with_normal_pads_exports() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_normal.kicad_pcb");
    let export = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap();
    assert_eq!(export.pad_count, 4);
    assert!(
        export.dsn.contains("(rect F.Cu -850 -850 850 850)")
            && export.dsn.contains("(rect B.Cu -850 -850 850 850)"),
        "{}",
        export.dsn
    );
}

/// KiCad's locked-via board, its via given a 1 mm `B.Cu` size under a
/// 0.6 mm front (#842).
#[test]
fn locked_via_with_a_per_layer_padstack_is_refused() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_locked_via.kicad_pcb"
    );
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules()).unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(reason))
                if reason.contains("locked via at (105, 50) mm has a 'front_inner_back' padstack")
        ),
        "{error:?}"
    );
}

/// KiCad 10's four-layer copy of the locked two-resistor board, with a
/// stock through-hole header and a locked track on `In1.Cu`. See its README.
const FOUR_LAYERS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb");
const FOUR_LAYERS_NATIVE_FILE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_four_layers.native-kicad-10.dsn"
);

fn four_layers_native() -> String {
    FOUR_LAYERS_NATIVE_FILE.to_string()
}

fn copper_of(table: &str) -> Result<Vec<String>> {
    copper_layers(&parse_sexp(&format!("(kicad_pcb (layers {table}))")).unwrap())
}

#[test]
fn copper_layers_run_top_to_bottom_whatever_the_file_order() {
    assert_eq!(
        copper_of(r#"(0 "F.Cu" signal) (2 "B.Cu" signal) (9 "F.Adhes" user)"#).unwrap(),
        ["F.Cu", "B.Cu"]
    );
    // KiCad 10 writes the table top to bottom, as in the four-layer fixture.
    assert_eq!(
        copper_of(r#"(0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" mixed) (2 "B.Cu" signal)"#)
            .unwrap(),
        ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
    );
    // An order KiCad does not write in the table gives the same stack.
    assert_eq!(
        copper_of(r#"(0 "F.Cu" signal) (2 "B.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" mixed)"#)
            .unwrap(),
        ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
    );
    for table in [
        r#"(0 "F.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)"#,
        r#"(0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal)"#,
        r#"(0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal)"#,
        r#"(0 "F.Cu" signal) (0 "F.Cu" signal) (2 "B.Cu" signal)"#,
        r#"(0 "F.Cu" signal)"#,
    ] {
        let board = format!("(kicad_pcb (layers {table}))");
        let error = export_dsn(Path::new("board.kicad_pcb"), &board, &rules()).unwrap_err();
        assert!(error.is::<ExportRefusal>(), "{table}: {error}");
        assert!(
            error
                .to_string()
                .contains("copper layers must be F.Cu, In1.Cu..In<N-2>.Cu and B.Cu"),
            "{table}: {error}"
        );
    }
    let no_copper = r#"(kicad_pcb (layers (9 "F.Adhes" user)))"#;
    let error = export_dsn(Path::new("board.kicad_pcb"), no_copper, &rules()).unwrap_err();
    assert!(!error.is::<ExportRefusal>(), "{error:#}");
    assert!(
        error
            .to_string()
            .contains("board layers table has no copper layers"),
        "{error:#}"
    );
}

#[test]
fn four_layer_board_exports_every_copper_layer() {
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        FOUR_LAYERS,
        &native_fixture_rules(),
    )
    .unwrap();
    assert_eq!(export.copper_layer_count, 4);
    let tree = parse_dsn_sexp(&export.dsn).unwrap();
    let identity = dsn_identity(&tree).unwrap();
    assert_eq!(
        identity.layers.values().collect::<Vec<_>>(),
        ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
    );
    // The header's through-hole pads and the via cover all four layers.
    for name in ["In1.Cu", "In2.Cu"] {
        assert!(
            export
                .dsn
                .contains(&format!("(rect {name} -850 -850 850 850)")),
            "{}",
            export.dsn
        );
        assert!(
            export.dsn.contains(&format!("(circle {name} 600)")),
            "{}",
            export.dsn
        );
    }
    assert!(
        export
            .dsn
            .contains("(path In1.Cu 250 105000 -50000 105000 -55000)"),
        "{}",
        export.dsn
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["copper_layers"], 4);
    assert_eq!(manifest["supported_profile"]["locked_track_count"], 2);
    assert_eq!(manifest["supported_profile"]["locked_via_count"], 1);
    assert_eq!(
        manifest["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|layer| (
                layer["index"].as_u64().unwrap(),
                layer["kicad_name"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [(0, "F.Cu"), (1, "In1.Cu"), (2, "In2.Cu"), (3, "B.Cu")]
    );
    let via = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|padstack| padstack["purpose"] == "via")
        .unwrap();
    assert_eq!(
        via["layers"],
        serde_json::json!(["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"])
    );
}

/// A through-hole pad that lacks its last layer's shape is refused, round or square.
#[test]
fn a_native_through_hole_pad_missing_a_layer_is_refused() {
    for (own, pin) in [
        ("      (shape (circle B.Cu 1700))\n", "'2'"),
        ("      (shape (rect B.Cu -850 -850 850 850))\n", "'1'"),
    ] {
        let changed = FOUR_LAYERS_NATIVE_FILE.replacen(own, "", 1);
        assert_ne!(changed, FOUR_LAYERS_NATIVE_FILE, "{own}");
        let error = adopt_native_dsn(native_baseline(FOUR_LAYERS), changed)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!(
                "changed pad geometry for component 'J1' pin {pin}"
            )),
            "{error}"
        );
    }
}

/// KiCad's own export of the same board passes the semantic comparison
/// layer by layer, pad by pad: both paths describe one routing job.
#[test]
fn four_layer_native_dsn_matches_the_rust_export() {
    let baseline = native_baseline(FOUR_LAYERS);
    let adopted = adopt_native_dsn(baseline, four_layers_native()).unwrap();
    assert_eq!(adopted.dsn, FOUR_LAYERS_NATIVE_FILE);
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    assert!(
        manifest["padstacks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|padstack| padstack["name"] == "Via[0-3]_600:300_um")
    );
}

#[test]
fn four_layer_through_hole_pad_must_cover_every_copper_layer() {
    let two_layer_pad = FOUR_LAYERS.replacen(
        r#"(layers "*.Cu" "*.Mask")"#,
        r#"(layers "F.Cu" "B.Cu" "*.Mask")"#,
        1,
    );
    assert_ne!(two_layer_pad, FOUR_LAYERS);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &two_layer_pad,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unsupported through-hole pad J1-1: copper layers are [F.Cu, B.Cu]"),
        "{error}"
    );
    let prep_error = prepare_export(
        Path::new("board.kicad_pcb"),
        &two_layer_pad,
        &native_fixture_rules(),
    )
    .err()
    .expect("partial-layer through-hole pad must be refused before export")
    .to_string();
    assert!(
        prep_error.contains("unsupported through-hole pad J1-1: copper layers are [F.Cu, B.Cu]"),
        "{prep_error}"
    );
    // KiCad saves a pad on every copper layer as `*.Cu`; a list in full
    // is accepted in the ordinal order of pad lists or top to bottom.
    for list in [
        r#""F.Cu" "B.Cu" "In1.Cu" "In2.Cu""#,
        r#""F.Cu" "In1.Cu" "In2.Cu" "B.Cu""#,
    ] {
        let listed = FOUR_LAYERS.replacen(
            r#"(layers "*.Cu" "*.Mask")"#,
            &format!(r#"(layers {list} "*.Mask")"#),
            1,
        );
        assert_ne!(listed, FOUR_LAYERS);
        export_dsn(
            Path::new("board.kicad_pcb"),
            &listed,
            &native_fixture_rules(),
        )
        .unwrap_or_else(|error| panic!("{list}: {error}"));
    }
    // Every layer named, but one of them twice, or one missing.
    for list in [
        r#""F.Cu" "B.Cu" "In1.Cu" "In2.Cu" "In2.Cu""#,
        r#""F.Cu" "B.Cu" "In1.Cu" "In1.Cu""#,
    ] {
        let repeated = FOUR_LAYERS.replacen(
            r#"(layers "*.Cu" "*.Mask")"#,
            &format!(r#"(layers {list} "*.Mask")"#),
            1,
        );
        let error = export_dsn(
            Path::new("board.kicad_pcb"),
            &repeated,
            &native_fixture_rules(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("unsupported through-hole pad J1-1: copper layers are"),
            "{list}: {error}"
        );
    }
}

#[test]
fn four_layer_locked_via_must_be_a_through_via() {
    let blind_span = FOUR_LAYERS.replacen(
        "(drill 0.3)\n\t\t(layers \"F.Cu\" \"B.Cu\")",
        "(drill 0.3)\n\t\t(layers \"F.Cu\" \"In1.Cu\")",
        1,
    );
    assert_ne!(blind_span, FOUR_LAYERS);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &blind_span,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unsupported locked via layer span [F.Cu, In1.Cu]; expected [F.Cu, B.Cu]"),
        "{error}"
    );
}

/// Freerouting 2.3.0 routed KiCad's native four-layer export on F.Cu,
/// In1.Cu and In2.Cu with two vias; the strict planner accepts the session, inner
/// layers included.
#[test]
fn freerouting_routes_four_layers_and_the_planner_accepts_it() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_four_layers.kicad_pcb");
    std::fs::write(&board, FOUR_LAYERS).unwrap();
    let baseline = export_dsn(&board, FOUR_LAYERS, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, four_layers_native()).unwrap();
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_four_layers.native-kicad-10.freerouting-2.3.0.ses"
    );
    let plan = crate::specctra_ses::parse_import_plan(&board, FOUR_LAYERS, &adopted.manifest, ses)
        .unwrap();
    let layers = plan
        .tracks
        .iter()
        .map(|track| track.layer.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(layers, BTreeSet::from(["F.Cu", "In1.Cu", "In2.Cu"]));
    assert_eq!(plan.vias.len(), 2);

    // A session that names a layer the manifest does not map is refused.
    let stray = ses.replacen("(path In2.Cu", "(path In3.Cu", 1);
    assert_ne!(stray, ses);
    let error =
        crate::specctra_ses::parse_import_plan(&board, FOUR_LAYERS, &adopted.manifest, &stray)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("SES path uses unknown layer 'In3.Cu'"),
        "{error}"
    );
}

/// The manifest's layer mappings are the count it declares, top to bottom.
#[test]
fn manifest_layer_mappings_must_match_its_copper_layer_count() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_four_layers.kicad_pcb");
    std::fs::write(&board, FOUR_LAYERS).unwrap();
    let export = export_dsn(&board, FOUR_LAYERS, &native_fixture_rules()).unwrap();
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_four_layers.native-kicad-10.freerouting-2.3.0.ses"
    );
    let adopted = adopt_native_dsn(export, four_layers_native()).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let mapping = "manifest layer mappings do not match its";
    let profile = "manifest does not describe the supported first routing profile";
    type ManifestEdit = fn(&mut serde_json::Value);
    let cases: [(&str, &str, ManifestEdit); 4] = [
        ("count", mapping, |m| {
            m["supported_profile"]["copper_layers"] = 2.into()
        }),
        // Three layers mapped as F.Cu, In1.Cu, B.Cu: only the count is wrong.
        ("odd", profile, |m| {
            m["supported_profile"]["copper_layers"] = 3.into();
            m["layers"].as_array_mut().unwrap().remove(2);
            m["layers"][2]["index"] = 2.into();
        }),
        // B.Cu unmapped: the session never routes on it.
        ("dropped", mapping, |m| {
            m["layers"].as_array_mut().unwrap().remove(3);
        }),
        ("swapped", mapping, |m| {
            m["layers"][1]["kicad_name"] = "In2.Cu".into();
            m["layers"][2]["kicad_name"] = "In1.Cu".into();
        }),
    ];
    for (name, expected, edit) in cases {
        let mut edited = manifest.clone();
        edit(&mut edited);
        let error =
            crate::specctra_ses::parse_import_plan(&board, FOUR_LAYERS, &edited.to_string(), ses)
                .unwrap_err()
                .to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }
    // A manifest of schema 2 has no pad drill on its pins and no size to the nanometre.
    for padstack in manifest["padstacks"].as_array_mut().unwrap() {
        padstack.as_object_mut().unwrap().remove("size_nm");
        padstack.as_object_mut().unwrap().remove("drill_nm");
    }
    for component in manifest["components"].as_array_mut().unwrap() {
        for pin in component["pads"].as_array_mut().unwrap() {
            pin.as_object_mut().unwrap().remove("drill_um");
        }
    }
    manifest["schema_version"] = 2.into();
    crate::specctra_ses::parse_import_plan(&board, FOUR_LAYERS, &manifest.to_string(), ses)
        .unwrap();
}

/// Two stock pin headers whose pads share 1.7 mm copper but not a drill
/// (1.0 and 0.8 mm). See its README.
const PADSTACK_DRILLS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_drills.kicad_pcb");
const PADSTACK_DRILLS_NATIVE_FILE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_padstack_drills.native-kicad-10.dsn"
);

fn padstack_drills_native() -> String {
    PADSTACK_DRILLS_NATIVE_FILE.to_string()
}

/// KiCad names both headers' pads after their copper alone: J1's 1.0 mm
/// and J2's 0.8 mm holes share one native padstack per shape. The manifest
/// keeps one entry per native name, each pin records its own drill, and no
/// pad padstack carries one.
#[test]
fn native_padstacks_merged_across_drills_are_adopted_with_one_entry_per_name() {
    let baseline =
        adopt_native_dsn(native_baseline(PADSTACK_DRILLS), padstack_drills_native()).unwrap();
    let manifest: Manifest = serde_json::from_str(&baseline.manifest).unwrap();
    let names = manifest
        .padstacks
        .iter()
        .map(|padstack| padstack.name.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), manifest.padstacks.len(), "{names:?}");
    assert!(names.contains("Rect[A]Pad_1700.000000x1700.000000_um"));
    assert!(
        manifest
            .padstacks
            .iter()
            .filter(|padstack| padstack.purpose == "pad")
            .all(|padstack| padstack.drill_um.is_none())
    );
    let drills = pin_drills(&baseline.manifest);
    assert_eq!(drills["J1-1"], Some(1000));
    assert_eq!(drills["J2-1"], Some(800));
}

/// The same pads in the Rust export: one padstack per copper, as KiCad's,
/// with the drill on each pin, and a session for that DSN imports.
#[test]
fn rust_export_merges_drills_into_one_padstack_per_copper_and_its_session_imports() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_padstack_drills.kicad_pcb");
    std::fs::write(&board, PADSTACK_DRILLS).unwrap();
    let export = export_dsn(&board, PADSTACK_DRILLS, &native_fixture_rules()).unwrap();
    let manifest: Manifest = serde_json::from_str(&export.manifest).unwrap();
    let pads = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "pad")
        .map(|padstack| (padstack.shape, padstack.size_x_um))
        .filter(|(_, size)| *size == 1700)
        .collect::<Vec<_>>();
    assert_eq!(pads, [(PadShape::Circle, 1700), (PadShape::Rect, 1700)]);
    let drills = pin_drills(&export.manifest);
    assert_eq!(drills["J1-1"], Some(1000));
    assert_eq!(drills["J2-1"], Some(800));
    let names = manifest
        .padstacks
        .iter()
        .map(|padstack| padstack.name.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), manifest.padstacks.len());
    // Freerouting 2.3.0's session for this board (0 unrouted) plans through the manifest.
    let ses = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_padstack_drills.freerouting-2.3.0.ses"
    );
    let plan =
        crate::specctra_ses::parse_import_plan(&board, PADSTACK_DRILLS, &export.manifest, ses)
            .unwrap();
    assert!(!plan.tracks.is_empty());
}

/// Two custom-shape through-hole pads of one copper (a polygon of three by one millimetre
/// around a one millimetre anchor) with drills of 0.5 and 0.7 mm, built in `pcbnew`. KiCad
/// names a padstack by its copper, so its DSN has one for both.
const CUSTOM_DRILLS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_custom_drills.kicad_pcb");
const CUSTOM_DRILLS_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_drills.native-kicad-10.dsn"
);
const CUSTOM_DRILLS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_custom_drills.native-kicad-10.freerouting-2.6.0.ses"
);

/// Custom pads of one copper and different drills share KiCad's padstack, as pads of
/// the other shapes do. Once the drill is on each pin their manifest entries are one, so
/// the manifest names the padstack once and the importer's name check passes.
#[test]
fn custom_through_hole_pads_with_different_drills_are_adopted_and_imported() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_custom_drills.kicad_pcb");
    std::fs::write(&board, CUSTOM_DRILLS).unwrap();
    let adopted = prepare_export(&board, CUSTOM_DRILLS, &native_fixture_rules())
        .and_then(|snapshot| snapshot.adopt_native(CUSTOM_DRILLS_NATIVE.to_string()))
        .unwrap();
    let manifest: Manifest = serde_json::from_str(&adopted.manifest).unwrap();
    let custom = manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "pad" && padstack.shape == PadShape::Custom)
        .collect::<Vec<_>>();
    assert_eq!(custom.len(), 1, "{:?}", manifest.padstacks);
    assert_eq!(pin_padstack_name(&manifest, "J1-1"), custom[0].name);
    assert_eq!(pin_padstack_name(&manifest, "J1-2"), custom[0].name);
    let drills = pin_drills(&adopted.manifest);
    assert_eq!(drills["J1-1"], Some(500));
    assert_eq!(drills["J1-2"], Some(700));
    // Freerouting 2.6.0's session for the DSN (0 unrouted) plans through the manifest.
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        CUSTOM_DRILLS,
        &adopted.manifest,
        CUSTOM_DRILLS_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
}

/// A native DSN gone stale against its board: pad 2's anchor is 1.2 mm now, and KiCad's DSN
/// of the board with 1 mm anchors still names one padstack for both custom pads (KiCad names
/// a custom padstack by its anchor size, so it never writes that pair for one board). The
/// two entries differ, `dedup()` keeps both, and the check after it refuses the name.
#[test]
fn a_native_dsn_that_names_one_padstack_for_two_custom_anchors_is_refused() {
    let second = CUSTOM_DRILLS.find("(pad \"2\" thru_hole custom").unwrap();
    let (before, after) = CUSTOM_DRILLS.split_at(second);
    let after = after.replacen("(size 1 1)", "(size 1.2 1.2)", 1);
    assert!(
        after != CUSTOM_DRILLS[second..],
        "no anchor size to replace"
    );
    let board = format!("{before}{after}");
    let error = prepare_export(
        Path::new("board.kicad_pcb"),
        &board,
        &native_fixture_rules(),
    )
    .and_then(|snapshot| snapshot.adopt_native(CUSTOM_DRILLS_NATIVE.to_string()))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("KiCad native DSN gives one padstack 'Cust["),
        "{error}"
    );
}

/// Entries that still differ after identical ones are merged cannot be one native
/// padstack, so a manifest that would name it twice is refused at adoption.
#[test]
fn a_native_padstack_name_shared_by_different_entries_is_refused() {
    let entry = |name: &str, size_x_um| ManifestPadstack {
        name: name.to_string(),
        purpose: "pad".to_string(),
        shape: PadShape::Rect,
        layers: vec!["F.Cu".to_string()],
        size_x_um,
        size_y_um: 800,
        corner_radius_um: None,
        offset_x_nm: None,
        offset_y_nm: None,
        drill_um: None,
        size_nm: None,
        drill_nm: None,
    };
    refuse_repeated_padstack_names(&[entry("A", 600), entry("B", 600)]).unwrap();
    let error = refuse_repeated_padstack_names(&[entry("A", 600), entry("A", 700)])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "KiCad native DSN gives one padstack 'A' to pads that the Rust export keeps apart"
        ),
        "{error}"
    );
}

/// The four-layer board with a GND plane on In1.Cu, a VCC plane on In2.Cu
/// and a GND pour on F.Cu and B.Cu, filled by KiCad. See its README.
const ZONES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_zones.kicad_pcb");
const ZONES_NATIVE_FILE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-10.dsn");
const ZONES_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-10.freerouting-2.3.0.ses"
);

fn zones_native() -> String {
    ZONES_NATIVE_FILE.to_string()
}

fn zone_counts(manifest: &serde_json::Value) -> Vec<(String, String, u64)> {
    manifest["zones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|zone| {
            (
                zone["layer"].as_str().unwrap().to_string(),
                zone["net"].as_str().unwrap().to_string(),
                zone["count"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn copper_zones_export_as_planes_on_each_layer_they_cover() {
    let export = native_baseline(ZONES);
    assert_eq!(export.copper_zone_count, 3);
    let identity = dsn_identity(&parse_dsn_sexp(&export.dsn).unwrap()).unwrap();
    let square = vec![
        (81000, -31000),
        (129000, -31000),
        (129000, -69000),
        (81000, -69000),
        (81000, -31000),
    ];
    let pour = vec![
        (82000, -60000),
        (95000, -60000),
        (95000, -68000),
        (82000, -68000),
        (82000, -60000),
    ];
    assert_eq!(
        identity.planes,
        [
            ("GND".to_string(), "B.Cu".to_string(), pour.clone()),
            ("GND".to_string(), "F.Cu".to_string(), pour),
            ("GND".to_string(), "In1.Cu".to_string(), square.clone()),
            ("VCC".to_string(), "In2.Cu".to_string(), square),
        ]
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    assert_eq!(manifest["supported_profile"]["copper_zones"], true);
    let count = |layer: &str, net: &str| (layer.to_string(), net.to_string(), 1);
    assert_eq!(
        zone_counts(&manifest),
        [
            count("B.Cu", "GND"),
            count("F.Cu", "GND"),
            count("In1.Cu", "GND"),
            count("In2.Cu", "VCC"),
        ]
    );
    // A board without zones writes neither planes nor an inventory.
    let plain = native_baseline(FOUR_LAYERS);
    assert_eq!(plain.copper_zone_count, 0);
    assert!(!plain.dsn.contains("(plane "), "{}", plain.dsn);
    let manifest: serde_json::Value = serde_json::from_str(&plain.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["copper_zones"], false);
    assert!(manifest.get("zones").is_none(), "{manifest}");
}

/// KiCad's own export writes the same planes, in another order.
#[test]
fn zone_native_dsn_matches_the_rust_export() {
    let adopted = adopt_native_dsn(native_baseline(ZONES), zones_native()).unwrap();
    assert_eq!(adopted.dsn, zones_native());
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    assert_eq!(zone_counts(&manifest).len(), 4);

    let moved = zones_native().replacen("95000 -60000", "95000 -61000", 1);
    assert_ne!(moved, zones_native());
    let renetted = zones_native().replacen("(plane VCC", "(plane GND", 1);
    let mut dropped = zones_native();
    let start = dropped.find("    (plane VCC").unwrap();
    let end = start + dropped[start..].find("))\n").unwrap() + 3;
    dropped.replace_range(start..end, "");
    for (name, native) in [
        ("moved", moved),
        ("renetted", renetted),
        ("dropped", dropped),
    ] {
        let error = adopt_native_dsn(native_baseline(ZONES), native)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("native DSN changed the copper-zone planes"),
            "{name}: {error}"
        );
    }
}

/// Freerouting 2.3.0 reaches the planes through vias; the planner takes
/// the session and carries the zone inventory to the import's response.
#[test]
fn freerouting_routes_to_the_planes_and_the_planner_keeps_the_zones() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_zones.kicad_pcb");
    std::fs::write(&board, ZONES).unwrap();
    let baseline = export_dsn(&board, ZONES, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, zones_native()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(&board, ZONES, &adopted.manifest, ZONES_SES)
        .unwrap();
    assert!(!plan.vias.is_empty());
    assert_eq!(
        plan.zones
            .iter()
            .map(|zone| (zone.layer.as_str(), zone.net.as_str(), zone.count))
            .collect::<Vec<_>>(),
        [
            ("B.Cu", "GND", 1),
            ("F.Cu", "GND", 1),
            ("In1.Cu", "GND", 1),
            ("In2.Cu", "VCC", 1)
        ]
    );
}

/// The manifest's zone inventory is the live board's, from schema 3.
#[test]
fn manifest_zone_inventory_must_match_the_live_board() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_zones.kicad_pcb");
    std::fs::write(&board, ZONES).unwrap();
    let adopted = adopt_native_dsn(
        export_dsn(&board, ZONES, &native_fixture_rules()).unwrap(),
        zones_native(),
    )
    .unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let inventory = "manifest copper-zone inventory does not match the live board snapshot";
    let flag = "manifest copper-zone flag does not match its zone inventory";
    type ManifestEdit = fn(&mut serde_json::Value);
    let cases: [(&str, &str, ManifestEdit); 6] = [
        ("count", inventory, |m| m["zones"][0]["count"] = 2.into()),
        ("net", inventory, |m| m["zones"][3]["net"] = "GND".into()),
        ("layer", inventory, |m| {
            m["zones"][2]["layer"] = "In2.Cu".into()
        }),
        ("dropped", inventory, |m| {
            m["zones"].as_array_mut().unwrap().remove(1);
        }),
        ("unflagged", flag, |m| {
            m["supported_profile"]["copper_zones"] = false.into()
        }),
        ("schema 2", flag, |m| m["schema_version"] = 2.into()),
    ];
    for (name, expected, edit) in cases {
        let mut edited = manifest.clone();
        edit(&mut edited);
        let error =
            crate::specctra_ses::parse_import_plan(&board, ZONES, &edited.to_string(), ZONES_SES)
                .unwrap_err()
                .to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }
    // A zone-free manifest against a board with zones.
    let mut emptied = manifest.clone();
    emptied.as_object_mut().unwrap().remove("zones");
    emptied["supported_profile"]["copper_zones"] = false.into();
    let error =
        crate::specctra_ses::parse_import_plan(&board, ZONES, &emptied.to_string(), ZONES_SES)
            .unwrap_err()
            .to_string();
    assert!(error.contains(inventory), "{error}");
}

/// What the planes cannot say exactly is refused, not approximated.
#[test]
fn zones_the_planes_cannot_describe_are_refused() {
    let plane = "(layer \"In1.Cu\")\n\t\t(uuid";
    let outline = "(polygon\n\t\t\t(pts\n\t\t\t\t(xy 81 31)";
    let cases = [
        (
            "netted rule area",
            ZONES.replacen("(name \"gnd_plane\")", "(name \"gnd_plane\") (keepout (tracks not_allowed) (vias allowed))", 1),
            "rule area 'gnd_plane' cannot belong to net 'GND'",
        ),
        (
            "no net",
            ZONES.replacen("(net \"VCC\")\n\t\t(layer \"In2.Cu\")", "(net \"\")\n\t\t(layer \"In2.Cu\")", 1),
            "copper zone 'vcc_plane' has no net",
        ),
        (
            "cutout",
            ZONES.replacen(
                outline,
                "(polygon (pts (xy 100 40) (xy 110 40) (xy 110 45)))\n\t\t(polygon\n\t\t\t(pts\n\t\t\t\t(xy 81 31)",
                1,
            ),
            "copper zone 'gnd_plane' on net 'GND' has 2 outlines",
        ),
        (
            "arc",
            ZONES.replacen(
                "(xy 81 31) (xy 129 31)",
                "(xy 81 31) (arc (start 100 31) (mid 105 30) (end 110 31)) (xy 129 31)",
                1,
            ),
            "outline has a 'arc' point",
        ),
        (
            "not copper",
            ZONES.replacen(plane, "(layer \"F.SilkS\")\n\t\t(uuid", 1),
            "copper zone 'gnd_plane' is on 'F.SilkS', which is not a copper layer of the board",
        ),
        (
            "padless net",
            ZONES.replacen("(net \"VCC\")\n\t\t(layer \"In2.Cu\")", "(net \"SPARE\")\n\t\t(layer \"In2.Cu\")", 1),
            "copper zone on net 'SPARE', which has no pad",
        ),
        (
            "footprint zone",
            ZONES.replacen(
                "(property \"Reference\" \"J1\"",
                "(zone (net \"GND\") (layer \"F.Cu\") (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1))))\n\t\t(property \"Reference\" \"J1\"",
                1,
            ),
            "footprint J1 contains a zone",
        ),
    ];
    for (name, board, expected) in cases {
        assert_ne!(board, ZONES, "{name}");
        let error = export_dsn(
            Path::new("board.kicad_pcb"),
            &board,
            &native_fixture_rules(),
        )
        .unwrap_err();
        assert!(
            matches!(error.downcast_ref::<ExportRefusal>(),
            Some(ExportRefusal::Profile(text)) if text.contains(expected)),
            "{name}: {error:#}"
        );
    }
    // `*.Cu` covers every copper layer, top to bottom.
    let all = ZONES.replacen(plane, "(layers \"*.Cu\")\n\t\t(uuid", 1);
    let export = export_dsn(Path::new("board.kicad_pcb"), &all, &native_fixture_rules()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(
        zone_counts(&manifest)
            .iter()
            .filter(|(_, net, _)| net == "GND")
            .map(|(layer, _, count)| (layer.as_str(), *count))
            .collect::<Vec<_>>(),
        [("B.Cu", 2), ("F.Cu", 2), ("In1.Cu", 1), ("In2.Cu", 1)]
    );
}

/// A copper layer the board marks `power` is a DSN `power` layer, where
/// Freerouting lays no track, as KiCad 10.0.8 writes it (`mixed` stays
/// `signal`); the native DSN must agree.
#[test]
fn power_layers_export_as_power_layers() {
    let board = ZONES
        .replacen("(4 \"In1.Cu\" signal)", "(4 \"In1.Cu\" power)", 1)
        .replacen("(6 \"In2.Cu\" signal)", "(6 \"In2.Cu\" mixed)", 1);
    assert_ne!(board, ZONES);
    let export = native_baseline(&board);
    let identity = dsn_identity(&parse_dsn_sexp(&export.dsn).unwrap()).unwrap();
    assert_eq!(
        identity.layer_types.values().collect::<Vec<_>>(),
        ["signal", "power", "signal", "signal"]
    );
    let power_native = zones_native().replacen(
        "(layer In1.Cu\n      (type signal)",
        "(layer In1.Cu\n      (type power)",
        1,
    );
    assert_ne!(power_native, zones_native());
    adopt_native_dsn(native_baseline(&board), power_native.clone()).unwrap();
    for (name, baseline, native) in [
        (
            "signal written as power",
            native_baseline(ZONES),
            power_native,
        ),
        (
            "power written as signal",
            native_baseline(&board),
            zones_native(),
        ),
    ] {
        let error = adopt_native_dsn(baseline, native).unwrap_err().to_string();
        assert!(
            error.contains("native DSN changed a copper layer's signal or power type"),
            "{name}: {error}"
        );
    }
}

const BOTTOM_SIDE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_bottom_side.kicad_pcb");
const BOTTOM_SIDE_NATIVE_FILE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_bottom_side.native-kicad-10.dsn"
);
const BOTTOM_SIDE_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_bottom_side.native-kicad-10.freerouting-2.3.0.ses"
);

fn bottom_side_native() -> String {
    BOTTOM_SIDE_NATIVE_FILE.to_string()
}

fn bottom_side_board() -> (tempfile::TempDir, std::path::PathBuf, ExportBundle) {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_bottom_side.kicad_pcb");
    std::fs::write(&board, BOTTOM_SIDE).unwrap();
    let baseline = export_dsn(&board, BOTTOM_SIDE, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, bottom_side_native()).unwrap();
    (temp, board, adopted)
}

/// Stock resistors at angles of more than six digits, one on the front and two on the
/// back, with KiCad 10.0.9's native DSN. See its README.
const BACK_ANGLES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_back_angles.kicad_pcb");
const BACK_ANGLES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_back_angles.native-kicad-10.dsn"
);
const BACK_ANGLES_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_back_angles.freerouting-2.5.0.ses"
);

/// KiCad writes a `(place ...)` angle to ten digits, or sixteen decimals when tiny, not to
/// the six of a pin's `(rotate ...)` (#1917).
#[test]
fn finely_turned_back_footprints_are_placed_as_kicad_places_them() {
    let export = native_baseline(BACK_ANGLES);
    for (reference, place) in [
        ("R3", "front 12.3456789"),
        ("R4", "back 192.3456789"),
        ("R5", "back 185.6730183"),
    ] {
        for (writer, dsn) in [("KiCad", BACK_ANGLES_NATIVE), ("Copperpour", &export.dsn)] {
            let line = dsn
                .lines()
                .find(|line| line.contains(&format!("(place {reference} ")))
                .unwrap();
            assert!(line.contains(&format!(" {place}")), "{writer}: {line}");
        }
    }
    let adopted = adopt_back_angles(BACK_ANGLES_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, BACK_ANGLES_NATIVE);
}

fn adopt_back_angles(native: String) -> Result<ExportBundle> {
    prepare_export(
        Path::new("board.kicad_pcb"),
        BACK_ANGLES,
        &native_fixture_rules(),
    )?
    .adopt_native(native)
}

/// Each saved angle with the `(place ... back ...)` angle KiCad 10.0.9 and 11.0.0-rc1
/// write for it, from the README's table.
#[test]
fn back_place_angles_are_the_ones_kicad_writes() {
    for (saved, placed) in [
        (0.0, 180.0),
        (180.0, 0.0),
        (-90.0, 90.0),
        (-12.3456789, 167.6543211),
        (-167.6543211, 12.3456789),
        (-33.33333333, 146.6666667),
        (179.9999999, 359.9999999),
        (-179.9999999, 0.000_000_099_999_994_1),
    ] {
        assert_eq!(back_place_degrees(saved), placed, "{saved}");
    }
}

/// Freerouting 2.5.0's session for the Rust writer's DSN has angles rounded to three
/// decimals: that is not a moved footprint, one thousandth further is.
#[test]
fn a_session_of_rounded_placement_angles_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_back_angles.kicad_pcb");
    std::fs::write(&board, BACK_ANGLES).unwrap();
    let export = export_dsn(&board, BACK_ANGLES, &native_fixture_rules()).unwrap();
    let plan = |ses: &str| {
        crate::specctra_ses::parse_import_plan(&board, BACK_ANGLES, &export.manifest, ses)
    };

    assert!(BACK_ANGLES_SES.contains("(place R4 1120000 -400000 back 192.346)"));
    assert_eq!(plan(BACK_ANGLES_SES).unwrap().vias.len(), 2);

    let turned = BACK_ANGLES_SES.replacen("back 192.346)", "back 192.347)", 1);
    assert_eq!(
        plan(&turned).unwrap_err().to_string(),
        "SES changes placement of component 'R4'"
    );
}

/// Stock resistors whose pins turn by rounding noise, with KiCad 10.0.9's native DSN and
/// Freerouting 2.6.0's session for it. See its README.
const TURN_RESIDUE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_pin_turn_residue.kicad_pcb");
const TURN_RESIDUE_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pin_turn_residue.native-kicad-10.dsn"
);
const TURN_RESIDUE_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_pin_turn_residue.native-kicad-10.freerouting-2.6.0.ses"
);

fn adopt_turn_residue(board: &Path, native: String) -> Result<ExportBundle> {
    prepare_export(board, TURN_RESIDUE, &native_fixture_rules())?.adopt_native(native)
}

/// The rounding of the saved angles leaves KiCad and Copperpour with other pin turns, a full
/// turn or one printed digit apart: they are the same turn (#1933).
#[test]
fn pin_turns_apart_by_rounding_noise_are_adopted() {
    let kicad = pin_rotations(TURN_RESIDUE_NATIVE);
    let ours = pin_rotations(&native_baseline(TURN_RESIDUE).dsn);
    for (reference, native_turn, turn) in [
        ("R3", "360", "0"),
        ("R4", "360", "0"),
        ("R5", "9.99998e-09", "0.00000001"),
        ("R6", "100", "100.001"),
    ] {
        for pin in ["1", "2"] {
            let key = (reference.to_string(), pin.to_string());
            assert_eq!(kicad[&key], native_turn, "KiCad {reference}-{pin}");
            assert_eq!(ours[&key], turn, "Copperpour {reference}-{pin}");
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_pin_turn_residue.kicad_pcb");
    std::fs::write(&board, TURN_RESIDUE).unwrap();
    let adopted = adopt_turn_residue(&board, TURN_RESIDUE_NATIVE.to_string()).unwrap();
    assert_eq!(adopted.dsn, TURN_RESIDUE_NATIVE);

    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        TURN_RESIDUE,
        &adopted.manifest,
        TURN_RESIDUE_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
}

/// Two printed digits apart is another turn, on either side of a full one.
#[test]
fn native_pin_turns_two_printed_digits_apart_are_refused() {
    for (from, to, reference) in [
        ("(rotate 100) 1", "(rotate 99.999) 1", "R6"),
        ("(rotate 100) 1", "(rotate 100.003) 1", "R6"),
        ("(rotate 9.99998e-09) 2", "(rotate 0.002) 2", "R5"),
        ("(rotate 9.99998e-09) 2", "(rotate 359.998) 2", "R5"),
        ("(rotate 9.99998e-09) 2", "(rotate 180) 2", "R5"),
    ] {
        let turned = TURN_RESIDUE_NATIVE.replacen(from, to, 1);
        assert_ne!(turned, TURN_RESIDUE_NATIVE, "{from}");
        let error = adopt_turn_residue(Path::new("board.kicad_pcb"), turned)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!(
                "native DSN changed pin rotation for component '{reference}'"
            )),
            "{to}: {error}"
        );
    }
}

/// The placement check stays exact: a back angle KiCad did not write is refused.
#[test]
fn a_native_dsn_that_turns_a_back_footprint_is_refused() {
    let turned = BACK_ANGLES_NATIVE.replacen("back 192.3456789", "back 192.346", 1);
    assert_ne!(turned, BACK_ANGLES_NATIVE);
    let error = adopt_back_angles(turned).unwrap_err().to_string();
    assert!(
        error.contains("native DSN changed placement or pins for component 'R4'"),
        "{error}"
    );
}

/// A bottom footprint is written as KiCad writes it: its front image,
/// SMD pads on F.Cu, placed `back` at KiCad's rotation plus 180, a pin's
/// own turn mirrored. KiCad's native DSN of the same board is adopted
/// unchanged, so both paths give the router the same placement (#430).
#[test]
fn bottom_footprints_are_written_as_kicads_native_export_writes_them() {
    let export = native_baseline(BOTTOM_SIDE);
    for place in [
        "(place R1 100000 -50000 front 0)",
        "(place R2 110000 -50000 back 270)",
        "(place U1 112000 -56000 back 330)",
        "(place R3 104000 -56000 back 315)",
        "(place J1 120000 -45000 back 180)",
    ] {
        assert!(export.dsn.contains(place), "{place}\n{}", export.dsn);
    }
    assert_eq!(export.component_side, "both");
    let native = bottom_side_native();
    let adopted = adopt_native_dsn(export, native.clone()).unwrap();
    assert_eq!(adopted.dsn, BOTTOM_SIDE_NATIVE_FILE);
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["component_side"], "both");
    let sides = manifest["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|component| {
            (
                component["reference"].as_str().unwrap(),
                component["side"].as_str().unwrap(),
                component["rotation_degrees"].as_f64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        sides,
        [
            ("J1", "back", 180.0),
            ("R1", "front", 0.0),
            ("R2", "back", 270.0),
            ("R3", "back", 315.0),
            ("U1", "back", 330.0),
        ]
    );
}

/// KiCad's front image of the bottom SOT-23W: pin 3 alone on the right,
/// pins 1 and 2 above and below on the left. A mirrored image would put
/// them on the other side, and the native DSN would be refused.
#[test]
fn a_bottom_footprints_image_is_the_unflipped_front_one() {
    let export = native_baseline(BOTTOM_SIDE);
    let rotations = pin_rotations(&export.dsn);
    assert_eq!(rotations[&("R3".to_string(), "2".to_string())], "90");
    for pin in ["1 -1200 950)", "2 -1200 -950)", "3 1200 0)"] {
        assert!(export.dsn.contains(pin), "{pin}\n{}", export.dsn);
    }
    let mirrored = bottom_side_native().replacen("3 1200 0)", "3 -1200 0)", 1);
    let error = adopt_native_dsn(native_baseline(BOTTOM_SIDE), mirrored)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("native DSN changed pin position for component 'U1' pin '3'"),
        "{error}"
    );
}

/// The layers of the padstack the manifest names for `dsn_pin`.
fn pin_padstack_layers(manifest: &str, dsn_pin: &str) -> serde_json::Value {
    let manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
    let padstack_name = manifest["components"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|component| component["pads"].as_array().unwrap())
        .find(|pin| pin["dsn_pin"] == dsn_pin)
        .unwrap_or_else(|| panic!("no pin {dsn_pin} in {manifest}"))["padstack_name"]
        .clone();
    manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|padstack| padstack["name"] == padstack_name)
        .unwrap_or_else(|| panic!("no padstack {padstack_name} in {manifest}"))["layers"]
        .clone()
}

/// An SMD pad of a bottom footprint on F.Cu, the far side's copper, is not
/// moved: the front image carries it on B.Cu, which the back placement flips
/// onto F.Cu, as it flips the footprint's own pads from F.Cu onto B.Cu. A
/// front footprint's SMD pad on B.Cu is carried on B.Cu likewise. An SMD
/// pad on an inner layer has no such place and is still refused.
#[test]
fn a_far_side_smd_pad_is_carried_on_the_image_back_layer() {
    let far_side = BOTTOM_SIDE.replacen(
        r#"(layers "B.Cu" "B.Mask" "B.Paste")"#,
        r#"(layers "F.Cu" "B.Mask" "B.Paste")"#,
        1,
    );
    assert_ne!(far_side, BOTTOM_SIDE);
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        &far_side,
        &native_fixture_rules(),
    )
    .unwrap();
    // R2 is on B.Cu: its far-side pad 1 is on the image's back layer and its
    // own pad 2 on the image's front layer.
    assert_eq!(
        pin_padstack_layers(&export.manifest, "R2-1"),
        serde_json::json!(["B.Cu"])
    );
    assert_eq!(
        pin_padstack_layers(&export.manifest, "R2-2"),
        serde_json::json!(["F.Cu"])
    );
    let front_on_back = FOUR_LAYERS.replacen(
        r#"(layers "F.Cu" "F.Mask" "F.Paste")"#,
        r#"(layers "B.Cu" "F.Mask" "F.Paste")"#,
        1,
    );
    assert_ne!(front_on_back, FOUR_LAYERS);
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        &front_on_back,
        &native_fixture_rules(),
    )
    .unwrap();
    // R1 is on F.Cu: its far-side pad 1 is on B.Cu, its own pad 2 on F.Cu.
    assert_eq!(
        pin_padstack_layers(&export.manifest, "R1-1"),
        serde_json::json!(["B.Cu"])
    );
    assert_eq!(
        pin_padstack_layers(&export.manifest, "R1-2"),
        serde_json::json!(["F.Cu"])
    );
    let inner = FOUR_LAYERS.replacen(
        r#"(layers "F.Cu" "F.Mask" "F.Paste")"#,
        r#"(layers "In1.Cu" "F.Mask" "F.Paste")"#,
        1,
    );
    assert_ne!(inner, FOUR_LAYERS);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &inner,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("copper layers are [In1.Cu]"), "{error}");
}

/// Freerouting 2.3.0 keeps every bottom placement and routes the bottom
/// pads on B.Cu; the strict planner accepts the session.
#[test]
fn freerouting_routes_bottom_pads_and_the_planner_accepts_it() {
    let (_temp, board, adopted) = bottom_side_board();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        BOTTOM_SIDE,
        &adopted.manifest,
        BOTTOM_SIDE_SES,
    )
    .unwrap();
    let back = plan
        .tracks
        .iter()
        .filter(|track| track.layer == "B.Cu")
        .count();
    assert!(back > 0, "{:?}", plan.tracks);
    assert_eq!(plan.vias.len(), 3);
}

/// The SES must keep each footprint's side: a bottom footprint the
/// session puts on the front is refused.
#[test]
fn a_session_that_turns_a_footprint_over_is_refused() {
    let (_temp, board, adopted) = bottom_side_board();
    let flipped = BOTTOM_SIDE_SES.replacen(
        "(place R2 1100000 -500000 back 270)",
        "(place R2 1100000 -500000 front 270)",
        1,
    );
    assert_ne!(flipped, BOTTOM_SIDE_SES);
    let error =
        crate::specctra_ses::parse_import_plan(&board, BOTTOM_SIDE, &adopted.manifest, &flipped)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("SES changes placement of component 'R2'"),
        "{error}"
    );
}

/// The manifest's sides are checked against the live board and its
/// profile against its components, whichever DSN was routed (#72).
#[test]
fn manifest_sides_must_match_the_board_and_the_profile() {
    let (_temp, board, adopted) = bottom_side_board();
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let plan = |manifest: &serde_json::Value| {
        crate::specctra_ses::parse_import_plan(
            &board,
            BOTTOM_SIDE,
            &manifest.to_string(),
            BOTTOM_SIDE_SES,
        )
        .unwrap_err()
        .to_string()
    };

    // R2 recorded on the front, the session too: the board says back.
    let mut front_r2 = manifest.clone();
    let r2 = front_r2["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|component| component["reference"] == "R2")
        .unwrap();
    r2["side"] = "front".into();
    let error = plan(&front_r2);
    assert!(
        error.contains(
            "routing manifest places R2 on the front side, the live board on the back side"
        ),
        "{error}"
    );

    // A profile that says front while components are on the back.
    let mut front_profile = manifest.clone();
    front_profile["supported_profile"]["component_side"] = "front".into();
    let error = plan(&front_profile);
    assert!(
        error.contains("manifest profile side 'front' does not match its components (both)"),
        "{error}"
    );

    let mut unknown = manifest.clone();
    unknown["supported_profile"]["component_side"] = "top".into();
    let error = plan(&unknown);
    assert!(
        error.contains("manifest does not describe the supported first routing profile"),
        "{error}"
    );
}

/// The profile side is derived from the footprints.
#[test]
fn the_profile_side_is_derived_from_the_footprints() {
    assert_eq!(native_baseline(FOUR_LAYERS).component_side, "front");
    assert_eq!(native_baseline(BOTTOM_SIDE).component_side, "both");
}

/// A board with every footprint on the back derives the `back` profile side:
/// the bottom-side fixture with its one front footprint, R1, flipped to
/// B.Cu with its pads.
#[test]
fn a_back_only_board_derives_the_back_profile_side() {
    let back_only = BOTTOM_SIDE
        .replacen(
            "\t(footprint \"Resistor_SMD:R_0402\"\n\t\t(layer \"F.Cu\")",
            "\t(footprint \"Resistor_SMD:R_0402\"\n\t\t(layer \"B.Cu\")",
            1,
        )
        .replacen(
            "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")",
            "(layers \"B.Cu\" \"B.Mask\" \"B.Paste\")",
            usize::MAX,
        );
    assert_ne!(back_only, BOTTOM_SIDE);
    let export = native_baseline(&back_only);
    assert_eq!(export.component_side, "back");
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["component_side"], "back");
    let sides: BTreeSet<String> = manifest["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|component| component["side"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(sides, BTreeSet::from(["back".to_string()]));
}

/// KiCad's stock TO-252-2 as U1 on the front and TO-263-2 as U2 flipped
/// to the bottom: each has four unnumbered paste-aperture pads over its
/// tab (#458). See its README.
const PASTE_PADS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_paste_pads.kicad_pcb");
const PASTE_PADS_NATIVE_FILE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_paste_pads.native-kicad-10.dsn");
const PASTE_PADS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_paste_pads.native-kicad-10.freerouting-2.5.0.ses"
);

fn paste_pads_native() -> String {
    PASTE_PADS_NATIVE_FILE.to_string()
}

fn non_copper_pads(manifest: &serde_json::Value, reference: &str) -> Vec<(String, String)> {
    manifest["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|component| component["reference"] == reference)
        .unwrap()["non_copper_pads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pad| {
            (
                pad["pad_number"].as_str().unwrap().to_string(),
                pad["layers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|layer| layer.as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect()
}

/// A pad on no copper layer is left out of the DSN image, as KiCad's
/// own export does, and listed in the manifest with its layers: front
/// apertures on F.Paste, bottom ones on B.Paste. KiCad's native DSN of
/// the same board is adopted unchanged (#458).
#[test]
fn paste_apertures_stay_out_of_the_dsn_and_in_the_manifest() {
    let export = native_baseline(PASTE_PADS);
    let pins = |image: &str| {
        let start = export.dsn.find(&format!("(image {image}")).unwrap();
        let body = &export.dsn[start..];
        let end = body.find("\n    (image ").unwrap_or(body.len());
        body[..end].matches("(pin ").count()
    };
    assert_eq!(pins("copperpour_image_U1"), 3);
    assert_eq!(pins("copperpour_image_U2"), 3);
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    let front = vec![(String::new(), "F.Paste".to_string()); 4];
    let back = vec![(String::new(), "B.Paste".to_string()); 4];
    assert_eq!(non_copper_pads(&manifest, "U1"), front);
    assert_eq!(non_copper_pads(&manifest, "U2"), back);
    // A footprint without such pads writes no list.
    let r1 = manifest["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|component| component["reference"] == "R1")
        .unwrap();
    assert!(r1.get("non_copper_pads").is_none(), "{r1}");
    let native = paste_pads_native();
    let adopted = adopt_native_dsn(export, native.clone()).unwrap();
    assert_eq!(adopted.dsn, native);
}

/// The live board's identities carry the same pads on no copper layer,
/// so the importer compares them with the manifest (#458).
#[test]
fn live_identities_list_the_pads_on_no_copper_layer() {
    let live = board_pin_identities(PASTE_PADS).unwrap();
    let u1 = live
        .values()
        .find(|footprint| footprint.pins.iter().any(|pin| pin.dsn_pin == "U1-2"))
        .unwrap();
    assert_eq!(u1.pins.len(), 3);
    assert_eq!(u1.non_copper_pads.len(), 4);
    assert!(
        u1.non_copper_pads
            .iter()
            .all(|pad| pad.pad_number.is_empty() && pad.layers == ["F.Paste"])
    );
}

/// Freerouting routes KiCad's native DSN, which has no aperture pads,
/// and the strict planner accepts the session against the manifest.
#[test]
fn a_session_for_a_board_with_paste_apertures_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_paste_pads.kicad_pcb");
    std::fs::write(&board, PASTE_PADS).unwrap();
    let baseline = export_dsn(&board, PASTE_PADS, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, paste_pads_native()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        PASTE_PADS,
        &adopted.manifest,
        PASTE_PADS_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
    assert_eq!(plan.vias.len(), 2);
}

/// Only a pad with no copper at all is set aside: an unnumbered pad
/// with copper is still refused.
#[test]
fn an_unnumbered_pad_with_copper_is_still_refused() {
    let with_copper =
        PASTE_PADS.replacen(r#"(layers "F.Paste")"#, r#"(layers "F.Cu" "F.Paste")"#, 1);
    assert_ne!(with_copper, PASTE_PADS);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &with_copper,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("footprint contains an unnumbered pad"),
        "{error}"
    );
}

/// Only an `smd` pad is set aside as a paste aperture: an unnumbered plated
/// pad on no copper layer is still refused, and a non-plated one is read as
/// a hole, which needs a drill.
#[test]
fn a_drilled_pad_on_no_copper_layer_is_still_refused() {
    for (pad_type, expected) in [
        ("np_thru_hole", "non-plated hole of U1 has no drill"),
        ("thru_hole", "footprint contains an unnumbered pad"),
    ] {
        let drilled = PASTE_PADS.replacen(
            r#"(pad "" smd roundrect"#,
            &format!(r#"(pad "" {pad_type} roundrect"#),
            1,
        );
        assert_ne!(drilled, PASTE_PADS);
        let error = export_dsn(
            Path::new("board.kicad_pcb"),
            &drilled,
            &native_fixture_rules(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{pad_type}: {error}");
    }
}

const TWO_RESISTORS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");

/// KiCad's stock TO-252-2 placed twice: U1 on the front (`TO-252-2`) and U2
/// flipped to the bottom (`TO-252-2::1`), routed by Freerouting 2.6.0 (#462).
const SAME_FOOTPRINT_BOTH_SIDES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.kicad_pcb"
);
const SAME_FOOTPRINT_BOTH_SIDES_NATIVE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.dsn"
);
const SAME_FOOTPRINT_BOTH_SIDES_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.freerouting-2.6.0.ses"
);

/// Freerouting 2.6.0 preserves KiCad's `TO-252-2` and `TO-252-2::1` images
/// when the same footprint is placed on both sides, so the strict planner
/// accepts the session (#462).
#[test]
fn same_footprint_on_both_sides_native_dsn_and_freerouting_2_6_session_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp
        .path()
        .join("specctra_same_footprint_both_sides.kicad_pcb");
    std::fs::write(&board, SAME_FOOTPRINT_BOTH_SIDES).unwrap();
    let baseline = export_dsn(&board, SAME_FOOTPRINT_BOTH_SIDES, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, SAME_FOOTPRINT_BOTH_SIDES_NATIVE.to_string()).unwrap();

    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let component = |reference: &str| {
        manifest["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["reference"] == reference)
            .unwrap()
    };
    assert_eq!(component("U1")["image_name"], "TO-252-2");
    assert_eq!(component("U1")["side"], "front");
    assert_eq!(component("U2")["image_name"], "TO-252-2::1");
    assert_eq!(component("U2")["side"], "back");

    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        SAME_FOOTPRINT_BOTH_SIDES,
        &adopted.manifest,
        SAME_FOOTPRINT_BOTH_SIDES_SES,
    )
    .unwrap();
    assert_eq!(plan.tracks.len(), 23);
    assert_eq!(plan.vias.len(), 4);
    assert!(plan.tracks.iter().any(|t| t.layer == "F.Cu"));
    assert!(plan.tracks.iter().any(|t| t.layer == "B.Cu"));
}

/// A Freerouting 2.5.0-style session that collapses `TO-252-2::1` onto
/// `TO-252-2` is still refused by the strict image check (#462).
#[test]
fn collapsed_second_image_session_is_still_refused() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp
        .path()
        .join("specctra_same_footprint_both_sides.kicad_pcb");
    std::fs::write(&board, SAME_FOOTPRINT_BOTH_SIDES).unwrap();
    let baseline = export_dsn(&board, SAME_FOOTPRINT_BOTH_SIDES, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, SAME_FOOTPRINT_BOTH_SIDES_NATIVE.to_string()).unwrap();
    let collapsed = super::test_collapse_second_to252_image(SAME_FOOTPRINT_BOTH_SIDES_SES);

    let error = crate::specctra_ses::parse_import_plan(
        &board,
        SAME_FOOTPRINT_BOTH_SIDES,
        &adopted.manifest,
        &collapsed,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("SES image for 'U2' changed from 'TO-252-2::1' to 'TO-252-2'"),
        "{error}"
    );
}

/// Local end-to-end check driving `route_specctra_dsn` against a real
/// Freerouting >= 2.6.0 JAR on the two-sided `TO-252-2` / `TO-252-2::1` native
/// DSN, then passing its SES to `parse_import_plan` (#462). Kept out of
/// `autorouting::freerouting` so the 2.5.0 matrix leg stays unaffected.
#[cfg(feature = "freerouting")]
#[tokio::test]
#[ignore = "requires Java and FREEROUTING_JAR (>= 2.6.0); on macOS set FREEROUTING_LOG=~/Library/Logs/freerouting/freerouting.log"]
async fn route_specctra_dsn_round_trips_same_footprint_on_both_sides() {
    let jar = std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR");
    let temp = tempfile::tempdir().unwrap();
    let board = temp
        .path()
        .join("specctra_same_footprint_both_sides.kicad_pcb");
    let dsn = temp.path().join("board.dsn");
    let ses = temp.path().join("board.ses");
    std::fs::write(&board, SAME_FOOTPRINT_BOTH_SIDES).unwrap();
    let baseline = export_dsn(&board, SAME_FOOTPRINT_BOTH_SIDES, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, SAME_FOOTPRINT_BOTH_SIDES_NATIVE.to_string()).unwrap();
    std::fs::write(&dsn, &adopted.dsn).unwrap();

    let handler = crate::test_handler(crate::tools::ServerConfig {
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 462,
            "method": "tools/call",
            "params": {
                "name": "route_specctra_dsn",
                "arguments": {
                    "dsn_path": dsn,
                    "ses_output_path": ses,
                    "jar_path": jar.to_string_lossy(),
                    "max_passes": 2,
                    "optimizer_enabled": false
                }
            }
        }))
        .await
        .unwrap();
    assert!(response.error.is_none(), "{response:?}");
    let result = response.result.unwrap();
    let body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_ne!(result["isError"], true, "{body}");
    assert_eq!(body["success"], true, "{body}");
    assert_eq!(body["unrouted_connections"], 0, "{body}");

    let ses_text = std::fs::read_to_string(&ses).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        SAME_FOOTPRINT_BOTH_SIDES,
        &adopted.manifest,
        &ses_text,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
    assert!(!plan.vias.is_empty());
}

/// R1's last pad, after which the hole fixtures add theirs.
const R1_LAST_PAD: &str = "(uuid \"80cbeaee-444b-4a13-95c2-2c277db1ac17\")\n\t\t)";

/// A 1.7 mm non-plated hole, as a stock key-switch footprint has.
const R1_HOLE: &str = "\n\t\t(pad \"\" np_thru_hole circle\n\t\t\t(at 0 1.2)\n\t\t\t(size 1.7 1.7)\n\t\t\t(drill 1.7)\n\t\t\t(layers \"*.Cu\" \"*.Mask\")\n\t\t\t(uuid \"5a0c1e2d-3b4f-4a6b-8c7d-9e0f1a2b3c4d\")\n\t\t)";

/// A stock M3 mounting hole: a footprint of one non-plated hole and no pad.
const MOUNTING_HOLE: &str = "\t(footprint \"MountingHole:MountingHole_3.2mm_M3\"\n\t\t(layer \"F.Cu\")\n\t\t(uuid \"44444444-4444-4444-8444-444444444444\")\n\t\t(at 90 40)\n\t\t(property \"Reference\" \"H1\"\n\t\t\t(at 0 -4 0)\n\t\t\t(layer \"F.SilkS\")\n\t\t\t(uuid \"44444444-4444-4444-8444-444444444445\")\n\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1 1)\n\t\t\t\t\t(thickness 0.15)\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t\t(pad \"\" np_thru_hole circle\n\t\t\t(at 0 0)\n\t\t\t(size 3.2 3.2)\n\t\t\t(drill 3.2)\n\t\t\t(layers \"*.Cu\" \"*.Mask\")\n\t\t\t(uuid \"44444444-4444-4444-8444-444444444446\")\n\t\t)\n\t)\n";

/// The two-resistor board, with LF line ends, with a hole in R1 and an M3
/// mounting hole H1.
fn board_with_holes() -> String {
    let base = TWO_RESISTORS.replace("\r\n", "\n");
    let with_hole = base.replacen(R1_LAST_PAD, &format!("{R1_LAST_PAD}{R1_HOLE}"), 1);
    assert!(with_hole != base, "R1's last pad not found");
    let with_mounting = with_hole.replacen("\t(gr_line", &format!("{MOUNTING_HOLE}\t(gr_line"), 1);
    assert!(with_mounting != with_hole, "no gr_line to insert H1 before");
    with_mounting
}

/// The body of one image in a DSN.
fn image_body<'a>(dsn: &'a str, image: &str) -> &'a str {
    let start = dsn.find(&format!("(image {image}")).unwrap();
    let body = &dsn[start..];
    let end = body.find("\n    (image ").unwrap_or(body.len());
    &body[..end]
}

/// A non-plated hole is a keep-out circle in its image on every signal
/// layer, at its pin-frame position; with no project file the diameter is
/// the drill plus twice KiCad's default 0.25 mm hole clearance. The manifest
/// lists the drill, and the pins are unchanged. A footprint of holes alone,
/// a mounting hole, exports with no pin.
#[test]
fn non_plated_holes_become_image_keepouts_and_manifest_entries() {
    let source = board_with_holes();
    let export = export_dsn(Path::new("board.kicad_pcb"), &source, &rules()).unwrap();
    assert_eq!(export.pad_count, 4);
    let r1 = image_body(&export.dsn, "copperpour_image_R1");
    assert_eq!(r1.matches("(pin ").count(), 2, "{r1}");
    assert!(r1.contains("(circle signal 2200 0 -1200)"), "{r1}");
    let h1 = image_body(&export.dsn, "copperpour_image_H1");
    assert_eq!(h1.matches("(pin ").count(), 0, "{h1}");
    assert!(h1.contains("(circle signal 3700 0 0)"), "{h1}");

    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    let component = |reference: &str| {
        manifest["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|component| component["reference"] == reference)
            .unwrap()
            .clone()
    };
    assert_eq!(
        component("R1")["holes"],
        serde_json::json!([{
            "pad_number": "",
            "pad_uuid": "5a0c1e2d-3b4f-4a6b-8c7d-9e0f1a2b3c4d",
            "x_nm": 0,
            "y_nm": -1_200_000,
            "drill_um": 1700,
        }])
    );
    assert_eq!(component("H1")["pads"], serde_json::json!([]));
    assert_eq!(component("H1")["holes"][0]["drill_um"], 3200);
    // A footprint without holes writes no list.
    assert!(component("R2").get("holes").is_none());

    // The DSN still parses, and the live board names the same holes.
    let mut tokenizer = ListTokenizer::new(BufReader::new(Cursor::new(export.dsn.as_bytes())));
    dsn::DsnFile::read_dsn(&mut tokenizer).unwrap();
    let live = board_pin_identities(&source).unwrap();
    let r1 = &live["11111111-1111-4111-8111-111111111111"];
    assert_eq!(r1.holes.len(), 1);
    assert_eq!(r1.holes[0].y_nm, -1_200_000);
}

/// A non-plated hole the router cannot treat as a keep-out is refused: a drill offset, or
/// copper around the hole.
#[test]
fn a_non_plated_hole_with_a_drill_offset_or_copper_around_it_is_refused() {
    let replacement = "(drill 1.7\n\t\t\t\t(offset 0.2 0)\n\t\t\t)";
    let source = board_with_holes().replacen("(drill 1.7)", replacement, 1);
    assert!(source != board_with_holes(), "no drill to replace");
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("has a drill offset"), "{error}");
    let ringed = board_with_holes().replacen("(size 1.7 1.7)", "(size 2.2 2.2)", 1);
    assert!(ringed != board_with_holes(), "no hole size to replace");
    let error = export_dsn(Path::new("board.kicad_pcb"), &ringed, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("has copper around its hole"), "{error}");
    // Copper beyond the hole on one axis only is copper around it too: a 1.7 mm hole under
    // a 1.7 x 2.2 mm oval pad, built in `pcbnew`.
    let error = export_dsn(Path::new("board.kicad_pcb"), HOLE_COPPER_ONE_AXIS, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("has copper around its hole"), "{error}");
    // The same size on no copper layer is only a mask opening: accepted.
    let unringed = ringed.replacen(
        "(layers \"*.Cu\" \"*.Mask\")\n\t\t\t(uuid \"5a0c",
        "(layers \"*.Mask\")\n\t\t\t(uuid \"5a0c",
        1,
    );
    assert!(unringed != ringed, "no hole layers to replace");
    export_dsn(Path::new("board.kicad_pcb"), &unringed, &rules()).unwrap();
}

const HOLES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_holes.kicad_pcb");
const HOLES_NATIVE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_holes.native-kicad-10.dsn");

/// Each component's keep-out circles in a DSN as (diameter, x, y) in
/// micrometres, sorted. KiCad's native DSN writes one circle per copper
/// layer (only `F.Cu` is read) in an image named after the footprint, which
/// `placement` maps to references; the Rust DSN writes one `signal` circle
/// in `copperpour_image_<reference>`.
fn keepout_circles(dsn: &str) -> BTreeMap<String, Vec<(f64, f64, f64)>> {
    // Whitespace collapsed, so a form split over lines reads as one.
    let text = dsn.split_whitespace().collect::<Vec<_>>().join(" ");
    let word_after = |at: usize, prefix: &str| -> String {
        text[at + prefix.len()..]
            .split([' ', ')'])
            .next()
            .unwrap()
            .to_string()
    };
    let mut image_refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut component = String::new();
    let mut circles: BTreeMap<String, Vec<(f64, f64, f64)>> = BTreeMap::new();
    let mut image = String::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with("(component ") {
            component = word_after(at, "(component ");
        } else if rest.starts_with("(place ") {
            image_refs
                .entry(component.clone())
                .or_default()
                .push(word_after(at, "(place "));
        } else if rest.starts_with("(image ") {
            image = word_after(at, "(image ");
        } else if let Some(circle) = rest.strip_prefix("(keepout \"\" (circle ") {
            let body = &circle[..circle.find(')').unwrap()];
            let mut fields = body.split_whitespace();
            let layer = fields.next().unwrap();
            if layer == "signal" || layer == "F.Cu" {
                let numbers: Vec<f64> = fields.map(|field| field.parse().unwrap()).collect();
                let entry = (
                    numbers[0],
                    numbers.get(1).copied().unwrap_or(0.0),
                    numbers.get(2).copied().unwrap_or(0.0),
                );
                let references = match image.strip_prefix("copperpour_image_") {
                    Some(reference) => vec![reference.to_string()],
                    None => image_refs.get(&image).cloned().unwrap_or_default(),
                };
                for reference in references {
                    circles.entry(reference).or_default().push(entry);
                }
            }
        }
        at += rest.chars().next().unwrap().len_utf8();
    }
    for list in circles.values_mut() {
        list.sort_by(|a, b| a.partial_cmp(b).unwrap());
    }
    circles
}

/// The KiCad-saved hole board (a stock MX switch turned 90 degrees on the
/// front, one turned 30 degrees on the back, a back-side M3 mounting hole;
/// project hole clearance 0.3 mm, hole-to-hole 0.4 mm) exports the same
/// keep-out circles as KiCad 10.0.8's own exporter: same positions, and the
/// drill grown by twice the hole clearance, not the hole-to-hole minimum.
#[test]
fn hole_keepouts_match_kicads_own_export_of_a_kicad_saved_board() {
    let native = keepout_circles(HOLES_NATIVE);
    let switch = vec![
        (2300.0, -7620.0, -5080.0),
        (2300.0, 2540.0, -5080.0),
        (4600.0, -2540.0, -5080.0),
    ];
    assert_eq!(native["SW1"], switch, "oracle: {native:?}");
    assert_eq!(native["SW2"], switch, "oracle: {native:?}");
    assert_eq!(native["H1"], vec![(3800.0, 0.0, 0.0)], "oracle: {native:?}");
    assert!(!native.contains_key("R1"));

    let holes_fixture = crate::test_support::core_fixture("specctra_holes.kicad_pcb");
    let export = export_dsn(&holes_fixture, HOLES, &rules()).unwrap();
    assert_eq!(keepout_circles(&export.dsn), native);

    // The manifest records the drill at the same image positions, in nm.
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    let holes = |reference: &str| {
        let component = manifest["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|component| component["reference"] == reference)
            .unwrap();
        let mut holes: Vec<(i64, i64, i64)> = component["holes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hole| {
                (
                    hole["drill_um"].as_i64().unwrap(),
                    hole["x_nm"].as_i64().unwrap(),
                    hole["y_nm"].as_i64().unwrap(),
                )
            })
            .collect();
        holes.sort();
        holes
    };
    let switch_holes = vec![
        (1700, -7_620_000, -5_080_000),
        (1700, 2_540_000, -5_080_000),
        (4000, -2_540_000, -5_080_000),
    ];
    assert_eq!(holes("SW1"), switch_holes);
    assert_eq!(holes("SW2"), switch_holes);
    assert_eq!(holes("H1"), vec![(3200, 0, 0)]);
}

/// A project hole clearance that is not a non-negative number refuses the
/// export of a board with holes; a project without the key uses KiCad's
/// 0.25 mm default. A board without holes never reads it.
#[test]
fn the_project_hole_clearance_is_read_and_checked() {
    let temp = tempfile::tempdir().unwrap();
    let board_path = temp.path().join("board.kicad_pcb");
    for (project, expected) in [
        ("{", "parse project"),
        (
            r#"{"board":{"design_settings":{"rules":{"min_hole_clearance":"bad"}}}}"#,
            "min_hole_clearance is not a number",
        ),
        (
            r#"{"board":{"design_settings":{"rules":{"min_hole_clearance":-0.1}}}}"#,
            "min_hole_clearance must be a non-negative finite number",
        ),
    ] {
        std::fs::write(board_path.with_extension("kicad_pro"), project).unwrap();
        let error = export_dsn(&board_path, &board_with_holes(), &rules())
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{project}: {error}");
        // No hole, no read: the two-resistor board still exports.
        export_dsn(&board_path, TWO_RESISTORS, &rules()).unwrap();
    }
    std::fs::write(
        board_path.with_extension("kicad_pro"),
        r#"{"board":{"design_settings":{"rules":{"min_hole_clearance":0.5}}}}"#,
    )
    .unwrap();
    let export = export_dsn(&board_path, &board_with_holes(), &rules()).unwrap();
    assert!(
        export.dsn.contains("(circle signal 4200 0 0)"),
        "{}",
        export.dsn
    );
    std::fs::write(board_path.with_extension("kicad_pro"), r#"{"board":{}}"#).unwrap();
    let export = export_dsn(&board_path, &board_with_holes(), &rules()).unwrap();
    assert!(
        export.dsn.contains("(circle signal 3700 0 0)"),
        "{}",
        export.dsn
    );
}

/// Two pads on no copper layer that share a UUID are refused at export,
/// as the import side refuses them in the manifest.
#[test]
fn a_pad_on_no_copper_layer_with_a_repeated_uuid_is_refused() {
    let repeated = PASTE_PADS.replacen(
        "aed7a5d2-2a7b-418d-86bb-2b666374d871",
        "a6cc1fb6-c476-4559-8318-c7e768ea2507",
        1,
    );
    assert_ne!(repeated, PASTE_PADS);
    let error = export_dsn(
        Path::new("board.kicad_pcb"),
        &repeated,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(
            "pad on no copper layer of U1 repeats the UUID a6cc1fb6-c476-4559-8318-c7e768ea2507"
        ),
        "{error}"
    );
}
const NATIVE_CIRCLE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_native_circle.kicad_pcb");
const NATIVE_CIRCLE_DSN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-10.dsn"
);
const NATIVE_CIRCLE_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_native_circle.native-kicad-10.freerouting-2.5.0.ses"
);

#[test]
fn native_profile_snapshot_identity_matches_existing_rust_semantics() {
    for source in [
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
        ROUNDED_OUTLINE,
        D_OUTLINE,
        ROTATED,
        FOUR_LAYERS,
        ZONES,
        BOTTOM_SIDE,
        OVAL_PADS,
        PASTE_PADS,
        RULE_AREAS,
    ] {
        let model = prepare_export(Path::new("board.kicad_pcb"), source, &stock_rules()).unwrap();
        let rust = model.export_rust().unwrap();
        let expected = dsn_identity(&parse_dsn_sexp(&rust.dsn).unwrap()).unwrap();
        assert_eq!(model.identity().unwrap(), expected);
    }
}

#[test]
fn native_profile_circle_is_adopted_and_its_session_is_bound() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, NATIVE_CIRCLE).unwrap();
    let model = prepare_export(&board, NATIVE_CIRCLE, &native_fixture_rules()).unwrap();
    // The Rust writer reads the circle too, as KiCad's native export does: a keep-out
    // beside the boundary, its vertices within max_error of the circle.
    let rust = model.export_rust().unwrap();
    let (center, radius) = ((120_000.0, -60_000.0), 2_000.0);
    for dsn in [rust.dsn.as_str(), NATIVE_CIRCLE_DSN] {
        assert_eq!(boundary_points(dsn).len(), 5);
        let keepouts = keepout_polygons(dsn);
        assert_eq!(keepouts.len(), 1);
        assert_eq!(keepouts[0].0, "signal");
        assert_eq!(keepouts[0].1.first(), keepouts[0].1.last());
        for p in &keepouts[0].1 {
            let error = ((p.0 - center.0).hypot(p.1 - center.1) - radius).abs();
            assert!(error <= 5.0, "vertex {p:?} is {error} um off");
        }
    }
    let native = model.adopt_native(NATIVE_CIRCLE_DSN.to_string()).unwrap();
    assert_eq!(native.dsn, NATIVE_CIRCLE_DSN);
    let manifest: serde_json::Value = serde_json::from_str(&native.manifest).unwrap();
    assert!(
        manifest["supported_profile"]["outline"]
            .as_str()
            .unwrap()
            .contains("KiCad-native")
    );
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        NATIVE_CIRCLE,
        &native.manifest,
        NATIVE_CIRCLE_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
    let stale = format!("{NATIVE_CIRCLE}\n");
    assert!(
        crate::specctra_ses::parse_import_plan(&board, &stale, &native.manifest, NATIVE_CIRCLE_SES)
            .is_err()
    );
    let changed = NATIVE_CIRCLE_DSN.replace("(place R1 100000 -50000", "(place R1 101000 -50000");
    assert_ne!(changed, NATIVE_CIRCLE_DSN);
    assert!(model.adopt_native(changed).is_err());
}

const RULE_AREAS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.kicad_pcb");
const RULE_AREAS_NATIVE_FILE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.native-kicad-10.dsn");
const RULE_AREAS_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_rule_areas.native-kicad-10.freerouting-2.5.0.ses"
);

#[test]
fn rule_areas_export_as_keepouts_on_each_layer_they_cover() {
    let export = native_baseline(RULE_AREAS);
    assert_eq!(export.rule_area_count, 3);
    let identity = dsn_identity(&parse_dsn_sexp(&export.dsn).unwrap()).unwrap();
    let antenna = vec![
        (113_000, -44_000),
        (117_000, -44_000),
        (117_000, -52_000),
        (113_000, -52_000),
        (113_000, -44_000),
    ];
    let wire_block = vec![
        (106_000, -52_000),
        (109_000, -52_000),
        (109_000, -57_000),
        (106_000, -57_000),
        (106_000, -52_000),
    ];
    let via_block = vec![
        (96_000, -44_000),
        (99_000, -44_000),
        (99_000, -48_000),
        (96_000, -48_000),
        (96_000, -44_000),
    ];
    assert_eq!(
        identity.keepouts,
        [
            (RuleAreaKind::Keepout, "B.Cu".to_string(), antenna.clone()),
            (RuleAreaKind::Keepout, "F.Cu".to_string(), antenna),
            (RuleAreaKind::WireKeepout, "F.Cu".to_string(), wire_block),
            (
                RuleAreaKind::ViaKeepout,
                "B.Cu".to_string(),
                via_block.clone()
            ),
            (RuleAreaKind::ViaKeepout, "F.Cu".to_string(), via_block),
        ]
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    assert_eq!(manifest["supported_profile"]["rule_areas"], true);
    assert_eq!(manifest["rule_areas"].as_array().unwrap().len(), 3);

    let plain = native_baseline(FOUR_LAYERS);
    assert_eq!(plain.rule_area_count, 0);
    assert!(!plain.dsn.contains("keepout"), "{}", plain.dsn);
    let manifest: serde_json::Value = serde_json::from_str(&plain.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["rule_areas"], false);
    assert!(manifest.get("rule_areas").is_none(), "{manifest}");
}

#[test]
fn rule_area_native_dsn_matches_the_rust_export() {
    let native_dsn = RULE_AREAS_NATIVE_FILE.to_string();
    let adopted = adopt_native_dsn(native_baseline(RULE_AREAS), native_dsn.clone()).unwrap();
    assert_eq!(adopted.dsn, native_dsn);

    let moved = native_dsn.replacen("117000 -52000", "117000 -53000", 1);
    assert_ne!(moved, native_dsn);
    let retyped = native_dsn.replacen("(wire_keepout ", "(keepout ", 1);
    assert_ne!(retyped, native_dsn);
    let mut dropped = native_dsn.clone();
    let start = dropped.find("    (wire_keepout ").unwrap();
    let end = start + dropped[start..].find("))\n").unwrap() + 3;
    dropped.replace_range(start..end, "");
    let extra = native_dsn.replacen(
        "    (via ",
        "    (keepout \"\" (polygon In1.Cu 0 85000 -35000 86000 -35000 86000 -36000 85000 -35000))\n    (via ",
        1,
    );
    for (name, native) in [
        ("moved", moved),
        ("retyped", retyped),
        ("dropped", dropped),
        ("extra", extra),
    ] {
        let error = adopt_native_dsn(native_baseline(RULE_AREAS), native)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("native DSN changed the rule-area keep-outs"),
            "{name}: {error}"
        );
    }
}

#[test]
fn freerouting_routes_around_rule_areas_and_the_planner_accepts_it() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_rule_areas.kicad_pcb");
    std::fs::write(&board, RULE_AREAS).unwrap();
    let baseline = export_dsn(&board, RULE_AREAS, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, RULE_AREAS_NATIVE_FILE.to_string()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        RULE_AREAS,
        &adopted.manifest,
        RULE_AREAS_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
    assert!(!plan.vias.is_empty());

    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    let inventory = "manifest rule-area inventory does not match the live board snapshot";
    let flag = "manifest rule-area flag does not match its rule-area inventory";
    type ManifestEdit = fn(&mut serde_json::Value);
    let cases: [(&str, &str, ManifestEdit); 6] = [
        ("kind", inventory, |m| {
            m["rule_areas"][0]["kind"] = "via_keepout".into()
        }),
        ("layer", inventory, |m| {
            m["rule_areas"][0]["layers"][0] = "In1.Cu".into()
        }),
        ("vertex", inventory, |m| {
            m["rule_areas"][0]["outline_um"][0]["x_um"] = 999999.into()
        }),
        ("dropped", inventory, |m| {
            m["rule_areas"].as_array_mut().unwrap().remove(1);
        }),
        ("unflagged", flag, |m| {
            m["supported_profile"]["rule_areas"] = false.into()
        }),
        ("schema 4", flag, |m| m["schema_version"] = 4.into()),
    ];
    for (name, expected, edit) in cases {
        let mut edited = manifest.clone();
        edit(&mut edited);
        let error = crate::specctra_ses::parse_import_plan(
            &board,
            RULE_AREAS,
            &edited.to_string(),
            RULE_AREAS_SES,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }
    let mut emptied = manifest.clone();
    emptied.as_object_mut().unwrap().remove("rule_areas");
    emptied["supported_profile"]["rule_areas"] = false.into();
    let error = crate::specctra_ses::parse_import_plan(
        &board,
        RULE_AREAS,
        &emptied.to_string(),
        RULE_AREAS_SES,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains(inventory), "{error}");
}

const FILL_ONLY: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_fill_only_rule_area.kicad_pcb");
const FILL_ONLY_NATIVE_FILE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fill_only_rule_area.native-kicad-10.dsn"
);
const FILL_ONLY_SES: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/specctra_fill_only_rule_area.native-kicad-10.freerouting-master.ses"
);

fn fill_only_snapshot(board: &Path, source: &str) -> RoutingSnapshot {
    prepare_export(board, source, &native_fixture_rules()).unwrap()
}

#[test]
fn fill_only_rule_areas_are_recorded_but_not_written_to_the_dsn() {
    let export = native_baseline(FILL_ONLY);
    assert_eq!(export.rule_area_count, 1);
    assert!(!export.dsn.contains("keepout"), "{}", export.dsn);
    assert_eq!(
        export.rule_areas_not_exported,
        [NotExportedRuleArea {
            label: "rule area 'no_pour'".to_string(),
            layers: vec!["F.Cu".to_string(), "B.Cu".to_string()],
            reason: FILL_ONLY_REASON,
        }]
    );
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["supported_profile"]["rule_areas"], true);
    let areas = manifest["rule_areas"].as_array().unwrap();
    assert_eq!(areas.len(), 1);
    assert_eq!(areas[0]["kind"], "fill_only");
    assert_eq!(areas[0]["layers"], serde_json::json!(["F.Cu", "B.Cu"]));
    assert_eq!(areas[0]["outline_um"][2]["x_um"], 118000);
    assert_eq!(areas[0]["outline_um"][2]["y_um"], -53000);

    // The same area with tracks forbidden is a keep-out again.
    let blocking =
        native_baseline(&FILL_ONLY.replacen("(tracks allowed)", "(tracks not_allowed)", 1));
    assert!(blocking.rule_areas_not_exported.is_empty());
    assert_eq!(
        blocking.dsn.matches("(wire_keepout ").count(),
        2,
        "{}",
        blocking.dsn
    );
}

#[test]
fn native_dsn_keepouts_of_fill_only_rule_areas_are_dropped() {
    let snapshot = fill_only_snapshot(Path::new("board.kicad_pcb"), FILL_ONLY);
    assert_eq!(FILL_ONLY_NATIVE_FILE.matches("(keepout ").count(), 2);
    let adopted = snapshot
        .adopt_native(FILL_ONLY_NATIVE_FILE.to_string())
        .unwrap();
    assert_eq!(adopted.native_keepouts_dropped, 2);
    assert!(!adopted.dsn.contains("keepout"), "{}", adopted.dsn);
    validate_dsn_syntax(&adopted.dsn, "adopted DSN").unwrap();
    // Nothing else of KiCad's DSN changes.
    let kept: Vec<&str> = FILL_ONLY_NATIVE_FILE
        .lines()
        .filter(|line| !line.contains("(keepout ") && !line.trim().starts_with("112000 -42000))"))
        .collect();
    assert_eq!(adopted.dsn.lines().collect::<Vec<_>>(), kept);
    assert_eq!(adopted.rule_areas_not_exported.len(), 1);

    // A KiCad that no longer writes them (10.0.9, KiCad#25959): nothing to drop.
    let again = snapshot.adopt_native(adopted.dsn.clone()).unwrap();
    assert_eq!(again.native_keepouts_dropped, 0);
    assert_eq!(again.dsn, adopted.dsn);

    // Only the exact outline and layer of a fill-only area is dropped.
    let moved = FILL_ONLY_NATIVE_FILE.replacen("118000 -53000", "118000 -54000", 1);
    assert_ne!(moved, FILL_ONLY_NATIVE_FILE);
    let error = snapshot.adopt_native(moved).unwrap_err().to_string();
    assert!(
        error.contains("native DSN changed the rule-area keep-outs"),
        "{error}"
    );
    let retyped = FILL_ONLY_NATIVE_FILE.replacen("(keepout ", "(wire_keepout ", 1);
    let error = snapshot.adopt_native(retyped).unwrap_err().to_string();
    assert!(
        error.contains("native DSN changed the rule-area keep-outs"),
        "{error}"
    );
}

#[test]
fn freerouting_routes_across_fill_only_rule_areas_and_the_planner_accepts_it() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_fill_only_rule_area.kicad_pcb");
    std::fs::write(&board, FILL_ONLY).unwrap();
    let adopted = fill_only_snapshot(&board, FILL_ONLY)
        .adopt_native(FILL_ONLY_NATIVE_FILE.to_string())
        .unwrap();
    let plan =
        crate::specctra_ses::parse_import_plan(&board, FILL_ONLY, &adopted.manifest, FILL_ONLY_SES)
            .unwrap();
    assert!(!plan.tracks.is_empty());

    // Control: the same session crosses the area, so a board where the area
    // forbids tracks and vias refuses it. KiCad's native DSN then matches it.
    let blocking = FILL_ONLY
        .replacen("(tracks allowed)", "(tracks not_allowed)", 1)
        .replacen("(vias allowed)", "(vias not_allowed)", 1);
    assert_ne!(blocking, FILL_ONLY);
    std::fs::write(&board, &blocking).unwrap();
    let adopted = fill_only_snapshot(&board, &blocking)
        .adopt_native(FILL_ONLY_NATIVE_FILE.to_string())
        .unwrap();
    assert_eq!(adopted.native_keepouts_dropped, 0);
    let error =
        crate::specctra_ses::parse_import_plan(&board, &blocking, &adopted.manifest, FILL_ONLY_SES)
            .unwrap_err()
            .to_string();
    assert!(error.contains("violates a rule-area keep-out"), "{error}");
}

#[test]
fn rule_area_vertices_must_be_exact_whole_micrometres() {
    for (mm, expected_um) in [
        (0.0, 0),
        (0.001, 1),
        (0.009, 9),
        (113.001, 113001),
        (-0.009, -9),
        (-44.029, -44029),
    ] {
        assert_eq!(
            exact_rule_area_um(Some(mm), "rule area x").unwrap(),
            expected_um
        );
    }
    for mm in [113.0006, -44.0004, 0.000001, -0.000001] {
        assert!(
            exact_rule_area_um(Some(mm), "rule area x")
                .unwrap_err()
                .to_string()
                .contains("whole-micrometre grid")
        );
    }
    // The review's 113.0006-mm edge must not become 113.001 mm: a
    // 0.25-mm track at x=112.876 would then be accepted with 0.4 um of
    // copper inside the original keep-out. Refuse the source snapshot.
    for (from, to, axis) in [
        ("(xy 113 44)", "(xy 113.0006 44)", "x"),
        ("(xy 113 44)", "(xy 113 44.0004)", "y"),
    ] {
        let source = RULE_AREAS.replacen(from, to, 1);
        assert_ne!(source, RULE_AREAS);
        let error = export_dsn(
            Path::new("board.kicad_pcb"),
            &source,
            &native_fixture_rules(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("whole-micrometre grid"), "{error}");
        assert!(
            error.contains(&format!("rule area 'antenna_keepout' {axis}")),
            "{error}"
        );
        assert!(board_rule_area_inventory(&source).is_err());
    }
    // Millimetre fractions that are whole micrometres remain exact in
    // both the DSN and the reverse manifest, including decimal 0.009.
    let source = RULE_AREAS
        .replace("(xy 113 44)", "(xy 113.009 44)")
        .replace("(xy 113 52)", "(xy 113.009 52)");
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        &source,
        &native_fixture_rules(),
    )
    .unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["rule_areas"][0]["outline_um"][0]["x_um"], 113009);
    assert!(export.dsn.contains("113009 -44000"), "{}", export.dsn);
}

#[test]
fn rule_areas_that_keepouts_cannot_describe_are_refused() {
    let cases = [
        (
            "placement enabled",
            RULE_AREAS.replacen("(placement\n\t\t\t(enabled no)", "(placement\n\t\t\t(enabled yes)", 1),
            "enables room placement",
        ),
        (
            "missing vias flag",
            RULE_AREAS.replacen("(vias not_allowed)", "", 1),
            "missing keepout 'vias' rule",
        ),
        (
            "cutout polygon",
            RULE_AREAS.replacen(
                "(polygon\n\t\t\t(pts\n\t\t\t\t(xy 113 44)",
                "(polygon (pts (xy 114 45) (xy 115 45) (xy 115 46)))\n\t\t(polygon\n\t\t\t(pts\n\t\t\t\t(xy 113 44)",
                1,
            ),
            "has 2 outlines",
        ),
        (
            "arc edge",
            RULE_AREAS.replacen(
                "(xy 113 44) (xy 117 44)",
                "(xy 113 44) (arc (start 114 44) (mid 115 43) (end 116 44)) (xy 117 44)",
                1,
            ),
            "outline has a 'arc' point",
        ),
        (
            "non-copper layer",
            RULE_AREAS.replacen(
                "(layers \"F.Cu\" \"B.Cu\")\n\t\t(uuid",
                "(layers \"F.Cu\" \"F.SilkS\")\n\t\t(uuid",
                1,
            ),
            "is on 'F.SilkS', which is not a copper layer of the board",
        ),
        (
            "footprint rule area on non-copper layer",
            RULE_AREAS.replacen(
                "(property \"Reference\" \"J1\"",
                "(zone (layer \"F.SilkS\") (keepout (tracks not_allowed) (vias allowed)) (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1))))\n\t\t(property \"Reference\" \"J1\"",
                1,
            ),
            "footprint J1 rule area is on 'F.SilkS', which is not a copper layer of the board",
        ),
    ];
    for (name, board, expected) in cases {
        assert_ne!(board, RULE_AREAS, "{name}");
        let error = export_dsn(
            Path::new("board.kicad_pcb"),
            &board,
            &native_fixture_rules(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }
    // `*.Cu` on a rule area expands across every copper layer in stack order.
    let all_cu = RULE_AREAS.replacen(
        "(zone\n\t\t(layer \"F.Cu\")",
        "(zone\n\t\t(layers \"*.Cu\")",
        1,
    );
    assert_ne!(all_cu, RULE_AREAS);
    let export = export_dsn(
        Path::new("board.kicad_pcb"),
        &all_cu,
        &native_fixture_rules(),
    )
    .unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    let wire = manifest["rule_areas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|area| area["kind"] == "wire_keepout")
        .unwrap();
    assert_eq!(
        wire["layers"],
        serde_json::json!(["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"])
    );
}

/// An SMD pad on the other side from its footprint, such as a connector's
/// anchor pad under the board, is carried on B.Cu in the front image, so
/// placing the footprint flips it onto the right layer; a pad on both outer
/// layers is still refused.
#[test]
fn an_smd_pad_on_the_far_side_is_carried_on_the_image_back_layer() {
    let base =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb")
            .replace("\r\n", "\n");
    // R1's last pad, after which the anchor pad goes.
    let last_pad = "(uuid \"80cbeaee-444b-4a13-95c2-2c277db1ac17\")\n\t\t)";
    let anchor = "\n\t\t(pad \"3\" smd rect\n\t\t\t(at 0 0.8)\n\t\t\t(size 0.6 0.5)\n\t\t\t(layers \"B.Cu\")\n\t\t\t(net \"GND\")\n\t\t\t(uuid \"6b1d2e3f-4a5b-4c6d-8e7f-0a1b2c3d4e5f\")\n\t\t)";
    let source = base.replacen(last_pad, &format!("{last_pad}{anchor}"), 1);
    assert!(source != base, "R1's last pad not found");
    let export = export_dsn(Path::new("board.kicad_pcb"), &source, &rules()).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    let padstack_name = manifest["components"][0]["pads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["pad_number"] == "3")
        .unwrap()["padstack_name"]
        .clone();
    let padstack = manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|padstack| padstack["name"] == padstack_name)
        .unwrap();
    assert_eq!(
        padstack["layers"],
        serde_json::json!(["B.Cu"]),
        "{padstack}"
    );

    let both = source.replacen("(layers \"B.Cu\")", "(layers \"F.Cu\" \"B.Cu\")", 1);
    assert!(both != source, "anchor layers not found");
    let error = export_dsn(Path::new("board.kicad_pcb"), &both, &rules())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("unsupported SMD pad R1-3: copper layers are [F.Cu, B.Cu]"),
        "{error}"
    );
}

/// `board` with each footprint's root `(at x y [rot])` spelled as KiCad 10.99's `(transform ...)` (#74).
fn with_transform_placements(board: &str) -> String {
    let mut in_footprint = false;
    let mut out = String::new();
    for line in board.split_inclusive('\n') {
        if line.starts_with("\t(") {
            in_footprint = line.starts_with("\t(footprint ");
        }
        let root_at = line
            .strip_prefix("\t\t(at ")
            .and_then(|rest| rest.trim_end().strip_suffix(')'));
        match root_at.filter(|_| in_footprint) {
            Some(values) => {
                let values: Vec<_> = values.split_whitespace().collect();
                let rotate = values.get(2).copied().unwrap_or("0");
                out.push_str(&format!(
                    "\t\t(transform\n\t\t\t(translate {} {})\n\t\t\t(rotate {rotate})\n\t\t\t(scale 1 1)\n\t\t)\n",
                    values[0], values[1]
                ));
                in_footprint = false;
            }
            None => out.push_str(line),
        }
    }
    out
}

/// A KiCad 10.99 board exports the DSN its `(at ...)` twin does, and KiCad 10's native DSN is adopted for it (#74).
#[test]
fn transform_placements_export_like_at_placements() {
    let rotated_45 = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.kicad_pcb"
    );
    let rotated_45_native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn"
    );
    for (name, source, native) in [
        ("rotated", ROTATED, ROTATED_NATIVE),
        ("rotated_45", rotated_45, rotated_45_native),
        ("bottom_side", BOTTOM_SIDE, BOTTOM_SIDE_NATIVE_FILE),
    ] {
        let nightly = with_transform_placements(source);
        assert_eq!(
            nightly.matches("(transform").count(),
            source.matches("\t(footprint ").count(),
            "{name}"
        );
        let legacy = native_baseline(source);
        let transformed = native_baseline(&nightly);
        assert_eq!(transformed.dsn, legacy.dsn, "{name}");
        let manifest = |json: &str| {
            let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
            value.as_object_mut().unwrap().remove("source_sha256");
            value
        };
        assert_eq!(
            manifest(&transformed.manifest),
            manifest(&legacy.manifest),
            "{name}"
        );
        adopt_native_dsn(transformed, native.to_string())
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
    }
}

/// The SES planner accepts Freerouting's session for the 10.99 spelling of the bottom-side board (#74).
#[test]
fn ses_import_plans_a_transform_placed_board() {
    let nightly = with_transform_placements(BOTTOM_SIDE);
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("specctra_bottom_side.kicad_pcb");
    std::fs::write(&board, &nightly).unwrap();
    let baseline = export_dsn(&board, &nightly, &native_fixture_rules()).unwrap();
    let adopted = adopt_native_dsn(baseline, bottom_side_native()).unwrap();
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        &nightly,
        &adopted.manifest,
        BOTTOM_SIDE_SES,
    )
    .unwrap();
    assert_eq!(plan.vias.len(), 3);
}

/// The pcbnew 10.99 fixture exports the DSN and manifest its `(at ...)` twin does (#74).
#[test]
fn pcbnew_written_transform_board_exports_like_its_at_twin() {
    let written = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_transform_footprints.kicad_pcb"
    );
    assert_eq!(written.matches("(transform").count(), 2);
    let rules: IpcEffectiveRoutingRules = ["/POT_LOW", "/POT_WIPER", "/VIN", "GND"]
        .into_iter()
        .map(|net| (net.to_string(), rules()["GND"].clone()))
        .collect();
    let export = |board: &str| export_dsn(Path::new("board.kicad_pcb"), board, &rules);
    // As written it has no outline and RV1 has unnumbered tabs: both forms refuse alike.
    let as_written = export(written).unwrap_err().to_string();
    let as_written_at = export(&copperpour_sexp::board::with_at_placements(written))
        .unwrap_err()
        .to_string();
    assert_eq!(as_written, as_written_at);
    assert!(!as_written.contains("position"), "{as_written}");
    // Test-only: add an Edge.Cuts box and drop RV1's oval tabs; placements stay as written.
    let corners = [(80, 110), (150, 110), (150, 175), (80, 175)];
    let outline: String = (0..4)
        .map(|i| {
            let ((x0, y0), (x1, y1)) = (corners[i], corners[(i + 1) % 4]);
            format!(
                "\t(gr_line (start {x0} {y0}) (end {x1} {y1}) (stroke (width 0.05) (type default)) \
                 (layer \"Edge.Cuts\") (uuid \"33333333-3333-4333-8333-33333333333{i}\"))\n"
            )
        })
        .collect();
    let mut nightly = written.replacen("\t(footprint ", &format!("{outline}\t(footprint "), 1);
    while let Some(start) = nightly.find("\t\t(pad \"\" thru_hole oval\n") {
        let end = start + nightly[start..].find("\n\t\t)\n").unwrap() + "\n\t\t)\n".len();
        nightly.replace_range(start..end, "");
    }
    assert_eq!(nightly.matches("(pad ").count(), 5);
    assert_eq!(nightly.matches("(transform").count(), 2);
    let legacy = copperpour_sexp::board::with_at_placements(&nightly);
    assert!(!legacy.contains("(transform"));
    let export = |board: &str| export(board).unwrap_or_else(|error| panic!("{error:#}"));
    let (transformed, at) = (export(&nightly), export(&legacy));
    assert!(transformed.dsn.contains("RV1") && transformed.dsn.contains("C1"));
    assert_eq!(transformed.dsn, at.dsn);
    let manifest = |json: &str| {
        let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
        value.as_object_mut().unwrap().remove("source_sha256");
        value
    };
    assert_eq!(manifest(&transformed.manifest), manifest(&at.manifest));
}

/// A footprint whose transform scales or mirrors is refused, naming it (#74).
#[test]
fn a_scaled_transform_placement_is_refused() {
    let nightly = with_transform_placements(ROTATED).replacen("(scale 1 1)", "(scale -1 1)", 1);
    let error = export_dsn(Path::new("board.kicad_pcb"), &nightly, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("scale -1 1"), "{error}");
}

/// The two-resistor board KiCad saved with a locked GND track and via.
const LOCKED_TWO_RESISTORS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb");

/// A net left out of routing (#1654) keeps its pins, so its locked copper
/// stays joined through its pads, and its fixed wiring stays; only its class
/// changes, to its rule group's unrouted class with the same rules, which
/// route_specctra_dsn tells Freerouting to ignore. The manifest names the
/// net and that class. Routing only the other nets is the same selection.
#[test]
fn a_net_left_out_of_routing_keeps_its_pins_and_locked_copper_in_an_unrouted_class() {
    let board = Path::new("board.kicad_pcb");
    let plain = export_dsn(board, LOCKED_TWO_RESISTORS, &rules()).unwrap();
    let mut snapshot = prepare_export(board, LOCKED_TWO_RESISTORS, &rules()).unwrap();
    let except = ["GND".to_string()].into_iter().collect();
    snapshot.select_routed_nets(None, Some(&except)).unwrap();
    assert_eq!(snapshot.unrouted_nets(), &except);
    let export = snapshot.export_rust().unwrap();

    // Each class is a block from `    (class <name> <nets>` to `    )`.
    let class_blocks = |dsn: &str| {
        let mut blocks = BTreeMap::new();
        let mut current: Option<(String, Vec<String>)> = None;
        for line in dsn.lines() {
            if let Some(head) = line.strip_prefix("    (class ") {
                let mut words = head.split_whitespace();
                let name = words.next().unwrap().to_string();
                current = Some((name, vec![words.collect::<Vec<_>>().join(" ")]));
            } else if let Some((_, block)) = current.as_mut() {
                if line == "    )" {
                    let (name, block) = current.take().unwrap();
                    blocks.insert(name, block);
                } else {
                    block.push(line.to_string());
                }
            }
        }
        blocks
    };
    let without_classes = |dsn: &str| {
        let mut inside = false;
        dsn.lines()
            .filter(|line| {
                if line.starts_with("    (class ") {
                    inside = true;
                }
                let keep = !inside;
                if inside && *line == "    )" {
                    inside = false;
                }
                keep
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let plain_classes = class_blocks(&plain.dsn);
    let classes = class_blocks(&export.dsn);
    assert_eq!(
        plain_classes.keys().collect::<Vec<_>>(),
        ["copperpour_class_0001"]
    );
    assert_eq!(
        classes.keys().collect::<Vec<_>>(),
        ["copperpour_class_0001", "copperpour_unrouted_0001"]
    );
    // The class count is of the classes written.
    assert_eq!(plain.class_count, plain_classes.len());
    assert_eq!(export.class_count, classes.len());
    assert_eq!(plain_classes["copperpour_class_0001"][0], "GND VCC");
    assert_eq!(classes["copperpour_class_0001"][0], "VCC");
    assert_eq!(classes["copperpour_unrouted_0001"][0], "GND");
    // Both classes carry the group's via and rules.
    for name in ["copperpour_class_0001", "copperpour_unrouted_0001"] {
        assert_eq!(
            classes[name][1..],
            plain_classes["copperpour_class_0001"][1..],
            "{name}"
        );
    }
    // Everything else is as the plain export writes it, GND's pins and its
    // locked track and via included.
    assert_eq!(without_classes(&export.dsn), without_classes(&plain.dsn));
    assert!(export.dsn.contains("(pins R1-2 R2-1)"), "{}", export.dsn);
    assert_eq!(
        export.dsn.matches("(type fix)").count(),
        2,
        "{}",
        export.dsn
    );

    let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    assert_eq!(manifest["schema_version"], MANIFEST_SCHEMA_VERSION);
    assert_eq!(manifest["unrouted_nets"], serde_json::json!(["GND"]));
    let net = |name: &str| {
        manifest["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|net| net["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(net("GND")["class_name"], "copperpour_unrouted_0001");
    assert_eq!(net("GND")["pins"].as_array().unwrap().len(), 2);
    assert_eq!(net("VCC")["class_name"], "copperpour_class_0001");
    let plain_manifest: serde_json::Value = serde_json::from_str(&plain.manifest).unwrap();
    assert!(plain_manifest.get("unrouted_nets").is_none());

    let mut only_vcc = prepare_export(board, LOCKED_TWO_RESISTORS, &rules()).unwrap();
    let only = ["VCC".to_string()].into_iter().collect();
    only_vcc.select_routed_nets(Some(&only), None).unwrap();
    let only_vcc = only_vcc.export_rust().unwrap();
    assert_eq!(only_vcc.dsn, export.dsn);
    assert_eq!(only_vcc.manifest, export.manifest);
}

/// A selection naming a net no pad is on, leaving no net to route, or
/// giving both lists is refused, and leaves the snapshot as it was.
#[test]
fn a_net_selection_naming_no_pad_or_leaving_nothing_to_route_is_refused() {
    let board = Path::new("board.kicad_pcb");
    let mut snapshot = prepare_export(board, LOCKED_TWO_RESISTORS, &rules()).unwrap();
    let set = |nets: &[&str]| {
        nets.iter()
            .map(|net| net.to_string())
            .collect::<BTreeSet<_>>()
    };
    for (only, except, refusal) in [
        (
            None,
            Some(set(&["GDN", "VCC"])),
            "no pad on the board is on net(s) 'GDN'",
        ),
        (
            Some(set(&["GND", "VCX"])),
            None,
            "no pad on the board is on net(s) 'VCX'",
        ),
        (
            None,
            Some(set(&["GND", "VCC"])),
            "the selection leaves no net to route",
        ),
        (
            Some(set(&["GND"])),
            Some(set(&["VCC"])),
            "give nets_to_route or nets_not_to_route, not both",
        ),
    ] {
        let error = snapshot
            .select_routed_nets(only.as_ref(), except.as_ref())
            .unwrap_err()
            .to_string();
        assert!(error.contains(refusal), "{error}");
        assert!(snapshot.unrouted_nets().is_empty());
    }
    assert_eq!(
        snapshot.export_rust().unwrap().dsn,
        export_dsn(board, LOCKED_TWO_RESISTORS, &rules())
            .unwrap()
            .dsn
    );
}

/// Comments are blanked where Freerouting's lexer skips them: `#` to the end
/// of the line and `/* … */`, starting a token. A `#` inside a token, in the
/// name after a naming keyword (any case), or in a `"` or `'` string stays,
/// and so does the quote `string_quote` names, which opens no string.
#[test]
fn dsn_comments_are_blanked_where_freerouting_skips_them() {
    for (dsn, comment) in [
        ("(a # x )\n(b)", "# x )"),
        ("(a # x\r\n(b))", "# x"),
        ("(a /* ) */ b)", "/* ) */"),
        // Without its end, each is a name to Freerouting, not a comment.
        ("(a # x", ""),
        ("(a /* x)\n(b)", ""),
        // `/*` and a `*` start a comment only when `*`s run up to the `/`.
        ("(a /**/ b)", "/**/"),
        ("(a /***/ b)", "/***/"),
        ("(a /** x ) */ b)", ""),
        ("(a \"x # y\") # z\n", "# z"),
        ("(a 'x # y') # z\n", "# z"),
        ("(string_quote \")\n # z\n", "# z"),
        ("(a b#c) (d)\n", ""),
        ("(net #A (pins A-1))\n", ""),
        ("(NET #A (pins A-1))\n", ""),
        ("(class\n  #A x)\n", ""),
        // In `network`, a class's nets and a net's pins are all names.
        ("(network (class A B #C /*D 'E #F) # x\n)", "# x"),
        ("(network (class A \"B # )\" #C\n#D (rule # x\n)))", "# x"),
        ("(network (net A (pins #B-1 /*C-2) # x\n))", "# x"),
        ("(network (net A (order #B-1) (fromto #C-2)))\n", ""),
        ("(network (net #A # x\n))", "# x"),
        ("(structure (class A # x\n))", "# x"),
        // One name ends the name state, even a name spelled as a keyword.
        ("(net net # )\n(b)", "# )"),
        ("(net via # (\n(b)", "# ("),
        ("(net \"x\" # z\n", "# z"),
        ("(string_quote string_quote # z\n", "# z"),
    ] {
        let expected = if comment.is_empty() {
            dsn.to_string()
        } else {
            dsn.replace(comment, &" ".repeat(comment.chars().count()))
        };
        assert_eq!(strip_dsn_comments(dsn), expected, "{dsn:?}");
    }
}

#[test]
fn footprint_rule_area_exports_keepouts_and_intersects_32_layer_copper_list() {
    // Stock RF_Module:ESP32-S3-WROOM-1 style keepout listing all 32 copper layers
    // on a 2-layer board (#1747).
    let all_32 = (1..=30)
        .map(|n| format!("\"In{n}.Cu\""))
        .collect::<Vec<_>>()
        .join(" ");
    let fp_keepout = format!(
        "(zone (layers \"F.Cu\" \"B.Cu\" {all_32}) \
         (keepout (tracks not_allowed) (vias not_allowed) (pads not_allowed) \
          (copperpour not_allowed) (footprints not_allowed)) \
         (placement (enabled no) (sheetname \"\")) \
         (polygon (pts (xy 90 40) (xy 98 40) (xy 98 45) (xy 90 45))))"
    );
    let fp_fill_only = "(zone (layer \"F.Cu\") \
        (keepout (tracks allowed) (vias allowed) (pads allowed) \
         (copperpour not_allowed) (footprints allowed)) \
        (polygon (pts (xy 82 40) (xy 86 40) (xy 86 45) (xy 82 45))))";
    let board = RULE_AREAS.replacen(
        "(property \"Reference\" \"J1\"",
        &format!("{fp_keepout}\n\t\t{fp_fill_only}\n\t\t(property \"Reference\" \"J1\""),
        1,
    );
    assert_ne!(board, RULE_AREAS);

    let base = export_dsn(
        Path::new("board.kicad_pcb"),
        RULE_AREAS,
        &native_fixture_rules(),
    )
    .unwrap();
    let exported = export_dsn(
        Path::new("board.kicad_pcb"),
        &board,
        &native_fixture_rules(),
    )
    .unwrap();
    let base_manifest: serde_json::Value = serde_json::from_str(&base.manifest).unwrap();
    let exp_manifest: serde_json::Value = serde_json::from_str(&exported.manifest).unwrap();
    let base_rule_areas: Vec<ManifestRuleArea> =
        serde_json::from_value(base_manifest["rule_areas"].clone()).unwrap();
    let exp_rule_areas: Vec<ManifestRuleArea> =
        serde_json::from_value(exp_manifest["rule_areas"].clone()).unwrap();
    // Two new rule areas in manifest (one Keepout on F.Cu+B.Cu, one FillOnly on F.Cu).
    assert_eq!(exp_rule_areas.len(), base_rule_areas.len() + 2);
    assert!(
        exp_rule_areas.iter().any(|area| {
            area.kind == RuleAreaKind::Keepout
                && area.layers == ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]
                && area.outline_um
                    == [
                        ManifestPointUm {
                            x_um: 90_000,
                            y_um: -40_000,
                        },
                        ManifestPointUm {
                            x_um: 98_000,
                            y_um: -40_000,
                        },
                        ManifestPointUm {
                            x_um: 98_000,
                            y_um: -45_000,
                        },
                        ManifestPointUm {
                            x_um: 90_000,
                            y_um: -45_000,
                        },
                    ]
        }),
        "{:?}",
        exp_rule_areas
    );
    assert!(
        exported
            .rule_areas_not_exported
            .iter()
            .any(|skipped| skipped.label.contains("footprint J1")),
        "{:?}",
        exported.rule_areas_not_exported
    );
    // DSN structure gets four additional keepout polygons (F.Cu, In1.Cu, In2.Cu, B.Cu),
    // not the FillOnly one.
    assert_eq!(
        exported.dsn.matches("(keepout \"\"").count(),
        base.dsn.matches("(keepout \"\"").count() + 4
    );
}

#[test]
fn kicad_10_and_10_99_footprint_rule_area_inventories_match() {
    let kicad10 = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb"
    );
    let kicad1099 = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas.kicad_pcb"
    );
    // R4 sits at -135 deg, so its rotated rule-area vertices fall off the whole-um grid
    // in both KiCad 10 and KiCad 10.99 and must be refused without rounding.
    for (name, src) in [("kicad10", kicad10), ("kicad1099", kicad1099)] {
        let err = board_rule_area_inventory(src).unwrap_err().to_string();
        assert!(
            err.contains("footprint R4 rule area") && err.contains("whole-micrometre grid"),
            "{name}: {err}"
        );
    }
    // Drop non-quarter-turn R3 (150 deg) and R4 (-135 deg) so R1 (0 deg) and R2 (90 deg)
    // compare directly between KiCad 10 board-space and KiCad 10.99 footprint-frame exports.
    let quarter_turns_only = |src: &str| {
        let mut out = src.to_string();
        let mut ranges: Vec<(usize, usize)> =
            copperpour_sexp::writer::direct_children_with_tag(src, "kicad_pcb", "footprint")
                .into_iter()
                .filter(|&(start, end)| {
                    src[start..end].contains("(property \"Reference\" \"R3\"")
                        || src[start..end].contains("(property \"Reference\" \"R4\"")
                })
                .collect();
        ranges.reverse();
        for (start, end) in ranges {
            out.replace_range(start..end, "");
        }
        out
    };
    let inv10 = board_rule_area_inventory(&quarter_turns_only(kicad10)).unwrap();
    let inv1099 = board_rule_area_inventory(&quarter_turns_only(kicad1099)).unwrap();
    assert_eq!(inv10.len(), 2);
    assert_eq!(inv10, inv1099);
}

#[test]
fn footprint_rule_area_refusals_and_180_270_footprint_frame_rotations() {
    // 1. Footprint rule area carrying a net must be refused.
    let with_net = RULE_AREAS.replacen(
        "(property \"Reference\" \"J1\"",
        "(zone (net 1) (net_name \"GND\") (layer \"F.Cu\") (keepout (tracks not_allowed) (vias allowed)) (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1))))\n\t\t(property \"Reference\" \"J1\"",
        1,
    );
    let err = export_dsn(
        Path::new("board.kicad_pcb"),
        &with_net,
        &native_fixture_rules(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("footprint J1 rule area") && err.contains("cannot belong to net"),
        "{err}"
    );

    // 2. Footprint-frame (version 20260616) arc and cutout refusals + 180/270 rotations.
    let fp_frame_board = |rot: i32, polygon: &str| {
        format!(
            r#"(kicad_pcb (version 20260616) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
  (gr_rect (start 0 0) (end 100 100) (layer "Edge.Cuts"))
  (footprint "Test:FP"
    (layer "F.Cu")
    (at 50 40 {rot})
    (property "Reference" "U1" (at 0 0) (layer "F.SilkS"))
    (zone
      (layer "F.Cu")
      (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour allowed) (footprints allowed))
      {polygon}
    )
  )
)"#
        )
    };
    let arc_err = board_rule_area_inventory(&fp_frame_board(
        0,
        "(polygon (pts (xy 0 0) (arc (start 0 0) (mid 1 1) (end 2 0)) (xy 1 2)))",
    ))
    .unwrap_err()
    .to_string();
    assert!(arc_err.contains("outline has a 'arc' point"), "{arc_err}");

    let cutout_err = board_rule_area_inventory(&fp_frame_board(
        0,
        "(polygon (pts (xy 0 0) (xy 4 0) (xy 4 4) (xy 0 4))) (polygon (pts (xy 1 1) (xy 2 1) (xy 2 2)))",
    ))
    .unwrap_err()
    .to_string();
    assert!(
        cutout_err.contains("has 2 outlines; an outline with a cutout is not exported"),
        "{cutout_err}"
    );

    // Local (1, 2) around (50, 40):
    // - 180° -> board (49, 38) -> Specctra (49_000, -38_000)
    // - 270° -> board (48, 41) -> Specctra (48_000, -41_000)
    let inv180 = board_rule_area_inventory(&fp_frame_board(
        180,
        "(polygon (pts (xy 1 2) (xy 3 2) (xy 3 5)))",
    ))
    .unwrap();
    assert_eq!(
        inv180[0].outline_um,
        [
            ManifestPointUm {
                x_um: 49_000,
                y_um: -38_000
            },
            ManifestPointUm {
                x_um: 47_000,
                y_um: -38_000
            },
            ManifestPointUm {
                x_um: 47_000,
                y_um: -35_000
            },
        ]
    );
    let inv270 = board_rule_area_inventory(&fp_frame_board(
        270,
        "(polygon (pts (xy 1 2) (xy 3 2) (xy 3 5)))",
    ))
    .unwrap();
    assert_eq!(
        inv270[0].outline_um,
        [
            ManifestPointUm {
                x_um: 48_000,
                y_um: -41_000
            },
            ManifestPointUm {
                x_um: 48_000,
                y_um: -43_000
            },
            ManifestPointUm {
                x_um: 45_000,
                y_um: -43_000
            },
        ]
    );
}

/// KiCad writes a layer's own name, which need not be ASCII, in every zone and window.
#[test]
fn a_kicad_11_dsn_with_a_renamed_layer_passes_the_syntax_check() {
    let start = FILL_ONLY_NATIVE_11.find("    (wire (polygon").unwrap();
    let end = FILL_ONLY_NATIVE_11.find("    (wire (path").unwrap();
    let mut two_zones = FILL_ONLY_NATIVE_11.to_string();
    two_zones.insert_str(end, &FILL_ONLY_NATIVE_11[start..end]);
    let renamed = two_zones.replace("B.Cu", "Süd");
    assert_eq!(renamed.matches("(window (polygon Süd").count(), 2);
    native::validate_dsn_syntax(&renamed, "native DSN").unwrap();
}
