use super::board::{
    exact_rule_area_um, hole_inside_copper, pin_rotation, roundrect_corner_radius_um,
};
use super::native::{
    dsn_identity, normalize_courtyard_outline_polygons, parse_dsn_sexp, polygons_trace_roundrect,
    refuse_repeated_padstack_names, validate_dsn_syntax, DsnShapeIdentity, OrderedF64,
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
        let outline = roundrect_outline(size_x, size_y, radius);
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

#[test]
fn rotated_45_native_dsn_with_nanometre_pins_is_adopted() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.kicad_pcb"
    );
    let native =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn");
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
    let legacy_ses =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.konnect.freerouting-2.3.0.ses");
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
        roundrect_corner_radius_um(&pad("0.243902"), 1025, 1400, "R2-1").unwrap(),
        250
    );
    let error = roundrect_corner_radius_um(&pad("0.6"), 1025, 1400, "R2-1")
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
    };
    assert!(polygons_trace_roundrect(shapes, &model(540, 640, 135)));
    assert!(!polygons_trace_roundrect(shapes, &model(550, 650, 137)));
    assert!(!polygons_trace_roundrect(shapes, &model(530, 630, 132)));
    // Within the arc error everywhere, but 1.5 um short of each side.
    assert!(!polygons_trace_roundrect(shapes, &model(544, 644, 135)));
    // KiCad's sharper corners stand about 4 um outside a 145 um corner.
    assert!(!polygons_trace_roundrect(shapes, &model(540, 640, 145)));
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
    assert!(manifest["supported_profile"]["pad_shapes"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!("oval")));
}

#[test]
fn an_oval_spine_runs_along_the_longer_side() {
    assert_eq!(oval_spine(600, 900), [(0.0, -150.0), (0.0, 150.0)]);
    assert_eq!(oval_spine(900, 600), [(-150.0, 0.0), (150.0, 0.0)]);
    assert_eq!(oval_spine(700, 700), [(0.0, 0.0), (0.0, 0.0)]);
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
    for (shape, size, radius, drill, offset, inside) in cases {
        // The bounding box of the copper holds the hole in every case.
        assert!(
            hole_inside_copper(PadShape::Rect, size, None, drill, offset),
            "{shape:?} {offset:?}: the box test refuses it"
        );
        assert_eq!(
            hole_inside_copper(shape, size, radius, drill, offset),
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
    assert!(adopted
        .manifest
        .contains("Oval[T]Pad_600.000000x901.000000_um"));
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
        include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_split_nets.kicad_pcb"),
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
        include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.kicad_pcb"),
        include_str!("../../../copperpour-core/tests/fixtures/specctra_duplicate_mp_stacked.native-kicad-10.dsn"),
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
    assert!(manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|padstack| padstack["name"] == "Via[0-1]_600:300_um"));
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
fn incomplete_effective_rules_are_refused() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let mut rules = rules();
    rules.get_mut("GND").unwrap().via_drill_mm = None;
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules)
        .unwrap_err()
        .to_string();
    assert!(error.contains("via drill"), "{error}");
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

#[test]
fn freerouting_session_preserves_locked_routing_outside_the_import_plan() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );
    let native = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.native-kicad-10.dsn"
    );
    let ses =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.freerouting-2.3.0.ses");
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
    let tree = parse_sexp(ROUNDED_OUTLINE).unwrap();
    let outline = simple_closed_outline(&tree, 5.0).unwrap();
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
        "one closed loop of Edge.Cuts lines and circular arcs, with arcs flattened within board max_error"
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
    for source in [two_lines, same_arc_twice] {
        assert_ne!(source, D_OUTLINE);
        let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
            .unwrap_err()
            .to_string();
        assert!(error.contains("enclose no area"), "{error}");
    }
}

#[test]
fn board_without_edge_cuts_is_refused() {
    let source = D_OUTLINE.replace("(layer \"Edge.Cuts\")", "(layer \"F.SilkS\")");
    assert_ne!(source, D_OUTLINE);
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("no Edge.Cuts lines or arcs"), "{error}");
}

#[test]
fn multiple_outline_loops_are_refused() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/specctra_multiple_outline_loops.kicad_pcb"
    );
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules())
        .unwrap_err()
        .to_string();
    assert!(error.contains("more than one loop"), "{error}");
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
    assert_eq!(outline_arc_error_um(&board_path, &tree).unwrap(), 10.0);
    let outline =
        simple_closed_outline(&tree, outline_arc_error_um(&board_path, &tree).unwrap()).unwrap();
    assert_eq!(outline.len(), 9 * 3 + 13 + 4 + 1);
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
    let native =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn");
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
            include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_front_inner_back.kicad_pcb"),
        ),
        (
            "custom",
            include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_custom.kicad_pcb"),
        ),
    ] {
        let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("pad J1-1 has a '{mode}' padstack")),
            "{error}"
        );
    }
}

/// KiCad always writes a mode; a block without one is refused all the same.
#[test]
fn padstack_without_a_mode_is_refused() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_padstack_custom.kicad_pcb")
            .replacen("(mode custom)", "", 1);
    let error = export_dsn(Path::new("board.kicad_pcb"), &source, &rules())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pad J1-1 has a padstack with no mode"),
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
    let error = export_dsn(Path::new("board.kicad_pcb"), source, &rules())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("locked via at (105, 50) mm has a 'front_inner_back' padstack"),
        "{error}"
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
        r#"(9 "F.Adhes" user)"#,
    ] {
        let error = copper_of(table).unwrap_err().to_string();
        assert!(
            error.contains("copper layers must be F.Cu, In1.Cu..In<N-2>.Cu and B.Cu"),
            "{table}: {error}"
        );
    }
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

/// KiCad's own export of the same board passes the semantic comparison
/// layer by layer, pad by pad: both paths describe one routing job.
#[test]
fn four_layer_native_dsn_matches_the_rust_export() {
    let baseline = native_baseline(FOUR_LAYERS);
    let adopted = adopt_native_dsn(baseline, four_layers_native()).unwrap();
    assert_eq!(adopted.dsn, FOUR_LAYERS_NATIVE_FILE);
    let manifest: serde_json::Value = serde_json::from_str(&adopted.manifest).unwrap();
    assert!(manifest["padstacks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|padstack| padstack["name"] == "Via[0-3]_600:300_um"));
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
    // A manifest of schema 2 has no pad drill on its pins.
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
    assert!(manifest
        .padstacks
        .iter()
        .filter(|padstack| padstack.purpose == "pad")
        .all(|padstack| padstack.drill_um.is_none()));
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
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{name}: {error}");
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
const BOTTOM_SIDE_SES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_bottom_side.native-kicad-10.freerouting-2.3.0.ses");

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
const PASTE_PADS_SES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_paste_pads.native-kicad-10.freerouting-2.5.0.ses");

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
    assert!(u1
        .non_copper_pads
        .iter()
        .all(|pad| pad.pad_number.is_empty() && pad.layers == ["F.Paste"]));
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
const SAME_FOOTPRINT_BOTH_SIDES_NATIVE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_same_footprint_both_sides.native-kicad-10.dsn");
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
fn native_profile_circle_is_adopted_without_running_rust_outline_and_its_session_is_bound() {
    let temp = tempfile::tempdir().unwrap();
    let board = temp.path().join("board.kicad_pcb");
    std::fs::write(&board, NATIVE_CIRCLE).unwrap();
    let model = prepare_export(&board, NATIVE_CIRCLE, &native_fixture_rules()).unwrap();
    assert!(model
        .export_rust()
        .unwrap_err()
        .to_string()
        .contains("gr_circle"));
    let native = model.adopt_native(NATIVE_CIRCLE_DSN.to_string()).unwrap();
    assert_eq!(native.dsn, NATIVE_CIRCLE_DSN);
    let manifest: serde_json::Value = serde_json::from_str(&native.manifest).unwrap();
    assert!(manifest["supported_profile"]["outline"]
        .as_str()
        .unwrap()
        .contains("KiCad-native"));
    let plan = crate::specctra_ses::parse_import_plan(
        &board,
        NATIVE_CIRCLE,
        &native.manifest,
        NATIVE_CIRCLE_SES,
    )
    .unwrap();
    assert!(!plan.tracks.is_empty());
    let stale = format!("{NATIVE_CIRCLE}\n");
    assert!(crate::specctra_ses::parse_import_plan(
        &board,
        &stale,
        &native.manifest,
        NATIVE_CIRCLE_SES
    )
    .is_err());
    let changed = NATIVE_CIRCLE_DSN.replace("(place R1 100000 -50000", "(place R1 101000 -50000");
    assert_ne!(changed, NATIVE_CIRCLE_DSN);
    assert!(model.adopt_native(changed).is_err());
}

const RULE_AREAS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.kicad_pcb");
const RULE_AREAS_NATIVE_FILE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.native-kicad-10.dsn");
const RULE_AREAS_SES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/specctra_rule_areas.native-kicad-10.freerouting-2.5.0.ses");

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
        assert!(exact_rule_area_um(Some(mm), "rule area x")
            .unwrap_err()
            .to_string()
            .contains("whole-micrometre grid"));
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
            "footprint rule area",
            RULE_AREAS.replacen(
                "(property \"Reference\" \"J1\"",
                "(zone (layer \"F.Cu\") (keepout (tracks not_allowed) (vias allowed)) (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1))))\n\t\t(property \"Reference\" \"J1\"",
                1,
            ),
            "footprint J1 contains a zone",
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
    let rotated_45_native =
        include_str!("../../../copperpour-core/tests/fixtures/specctra_rotated_footprints_45.native-kicad-10.dsn");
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
