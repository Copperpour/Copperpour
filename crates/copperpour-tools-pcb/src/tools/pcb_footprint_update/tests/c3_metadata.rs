use super::*;
use crate::tools::library_footprint::{
    footprint_clearance, footprint_private_layers, unsupported_features,
    validate_supported_children, CarriedByKiCad,
};
use crate::tools::pcb_components::PreparedFootprintPlacement;
use kiapi::board::types::{BoardLayer, FootprintInstance};
use kiapi::common::types::StrokeLineStyle;

const CLEARANCE_MOD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_clearance.kicad_mod");
const DASH_MOD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_dash.kicad_mod");
const PRIVATE_LAYERS_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_85_c3_private_layers.kicad_mod"
);
const VARIANTS_MOD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_variants.kicad_mod");

const CAPTURES: &[(&str, &str, &str, &[u8])] = &[
    (
        "U1",
        "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm",
        CLEARANCE_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_U1.ipc.bin"),
    ),
    (
        "U10",
        "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm",
        CLEARANCE_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_U10.ipc.bin"),
    ),
    (
        "J1",
        "Connector_Card:SD_Card_Device_16mm_SlotDepth",
        DASH_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_J1.ipc.bin"),
    ),
    (
        "K1",
        "Relay_THT:Relay_SPDT_Fujitsu_FTR-LYCA005x_FormC_Vertical",
        PRIVATE_LAYERS_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_K1.ipc.bin"),
    ),
    (
        "K10",
        "Relay_THT:Relay_SPDT_Fujitsu_FTR-LYCA005x_FormC_Vertical",
        PRIVATE_LAYERS_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_K10.ipc.bin"),
    ),
    (
        "K2",
        "C3Test:C3_Variants",
        VARIANTS_MOD,
        include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_c3_K2.ipc.bin"),
    ),
];

fn capture(reference: &str) -> (&'static str, &'static str, FootprintInstance) {
    let (_, lib_id, source, bytes) = CAPTURES
        .iter()
        .find(|(name, _, _, _)| *name == reference)
        .unwrap_or_else(|| panic!("missing capture {reference}"));
    (
        lib_id,
        source,
        FootprintInstance::decode(*bytes).expect("valid FootprintInstance capture"),
    )
}

fn four_layers() -> CopperStack {
    CopperStack::new(4).unwrap()
}

fn plan_with_library(
    current: &FootprintInstance,
    lib_nick: &str,
    entry: &str,
    source: &str,
    resets: Resets,
) -> UpdatePlan {
    let dir = tempfile::tempdir().unwrap();
    let pretty = dir.path().join(format!("{lib_nick}.pretty"));
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join(format!("{entry}.kicad_mod")), source).unwrap();
    std::fs::write(
        dir.path().join("fp-lib-table"),
        format!(
            "(fp_lib_table\n  (version 7)\n  (lib (name \"{lib_nick}\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{lib_nick}.pretty\")(options \"\")(descr \"\"))\n)\n"
        ),
    )
    .unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "").unwrap();
    let kicad = copperpour_ipc::IpcKiCadVersion {
        major: 10,
        minor: 0,
        patch: 8,
        full_version: "10.0.8".to_string(),
    };
    plan_updates(
        &board,
        &[builders::pack_any(
            current,
            "kiapi.board.types.FootprintInstance",
        )],
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        &UpdateFilters {
            resets,
            ..UpdateFilters::default()
        },
        &kicad,
    )
}

fn refresh(
    current: &FootprintInstance,
    library_id: &str,
    source: &str,
    resets: Resets,
) -> (FootprintInstance, BTreeSet<ChangedDomain>) {
    let library = parse_library_footprint(library_id, source).unwrap();
    let built = build_updated_instance(
        current,
        &library,
        four_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    let updated = FootprintInstance::decode(built.item.value.as_slice()).unwrap();
    let (domains, _) = planned_changed_domains(current, &updated).unwrap();
    (updated, domains)
}

/// Every KiCad 10.0.8 stock capture (front 0° and back 37°) matches its
/// library footprint with zero planned changes, both with and without
/// `reset_clearance_overrides`.
#[test]
fn stock_c3_captures_plan_noop_on_front_and_back() {
    for &(reference, library_id, source, bytes) in CAPTURES {
        let current = FootprintInstance::decode(bytes).unwrap();
        let root = copperpour_sexp::parse_sexp(source).unwrap();
        assert_eq!(unsupported_features(&root).unwrap(), Vec::<String>::new());
        validate_supported_children(&root).unwrap();
        for resets in [
            Resets::default(),
            Resets {
                clearance_overrides: true,
                ..Resets::default()
            },
        ] {
            let (_, domains) = refresh(&current, library_id, source, resets);
            assert_eq!(domains, BTreeSet::new(), "{reference} ({resets:?})");
        }
    }
}

/// Footprint `(clearance ...)` is kept unless `reset_clearance_overrides` is
/// set, and then resets to the library's clearance (including explicit 0 mm
/// in KiCad 10 files).
#[test]
fn footprint_clearance_is_kept_or_reset_and_verified_on_readback() {
    let reset_clearance = Resets {
        clearance_overrides: true,
        ..Resets::default()
    };
    for (reference, expected_nm) in [("U1", 200_000_i64), ("U10", 200_000_i64), ("K2", 0_i64)] {
        let (lib_id, source, mut current) = capture(reference);
        current
            .overrides
            .get_or_insert_with(Default::default)
            .copper_clearance = Some(kiapi::common::types::Distance { value_nm: 350_000 });

        let (kept, kept_domains) = refresh(&current, lib_id, source, Resets::default());
        assert_eq!(kept_domains, BTreeSet::new(), "{reference} keep");
        assert_eq!(
            kept.overrides.unwrap().copper_clearance.unwrap().value_nm,
            350_000,
            "{reference} keep"
        );

        let (reset, reset_domains) = refresh(&current, lib_id, source, reset_clearance);
        assert_eq!(
            reset_domains,
            BTreeSet::from([ChangedDomain::ClearanceOverrides]),
            "{reference} reset"
        );
        assert_eq!(
            reset.overrides.unwrap().copper_clearance.unwrap().value_nm,
            expected_nm,
            "{reference} reset"
        );

        // Post-commit readback catches KiCad dropping the reset clearance.
        let (lib_nick, entry) = lib_id.split_once(':').unwrap();
        let mut plan = plan_with_library(&current, lib_nick, entry, source, reset_clearance);
        assert_eq!(plan.status, PlanStatus::Ready, "{reference}");
        let mut dropped = current.clone();
        dropped.overrides.as_mut().unwrap().copper_clearance = None;
        let failures = verify_refresh(
            &[builders::pack_any(
                &dropped,
                "kiapi.board.types.FootprintInstance",
            )],
            &mut plan,
            false,
        );
        assert_eq!(
            failures.len(),
            1,
            "{reference} dropped clearance must fail readback"
        );
        assert!(
            failures[0].1.contains("ClearanceOverrides"),
            "{reference}: {}",
            failures[0].1
        );
    }
}

/// Graphic stroke `(type dash|dot|dash_dot|dash_dot_dot)` is preserved across
/// plan, apply, back-side mirror, and post-commit readback.
#[test]
fn graphic_stroke_styles_plan_apply_and_verify_on_readback() {
    let reference = "J1";
    let (lib_id, source, mut current) = capture(reference);
    // Mutate the dashed graphic on the board to solid.
    let mut mutated = false;
    for item in &mut current.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("BoardGraphicShape") {
            let mut shape =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            if let Some(stroke) = shape
                .shape
                .as_mut()
                .and_then(|s| s.attributes.as_mut())
                .and_then(|a| a.stroke.as_mut())
            {
                if stroke.style == StrokeLineStyle::SlsDash as i32 {
                    stroke.style = StrokeLineStyle::SlsSolid as i32;
                    mutated = true;
                }
            }
            *item = builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
        }
    }
    assert!(mutated, "{reference} capture should have a dashed stroke");

    let (_updated, domains) = refresh(&current, lib_id, source, Resets::default());
    assert_eq!(
        domains,
        BTreeSet::from([ChangedDomain::Graphics]),
        "{reference}"
    );

    let (lib_nick, entry) = lib_id.split_once(':').unwrap();
    let mut plan = plan_with_library(&current, lib_nick, entry, source, Resets::default());
    assert_eq!(plan.status, PlanStatus::Ready, "{reference}");
    // Readback fails when KiCad drops the dashed stroke back to solid.
    let failures = verify_refresh(
        &[builders::pack_any(
            &current,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut plan,
        false,
    );
    assert_eq!(
        failures.len(),
        1,
        "{reference} dropped dash must fail readback"
    );
    assert!(
        failures[0].1.contains("Graphics"),
        "{reference}: {}",
        failures[0].1
    );

    // Readback passes when observed holds the restored dashed stroke
    // (with KiCad-assigned child parent KIIDs intact, as in the capture).
    let (_, _, original_capture) = capture(reference);
    let mut ok_plan = plan_with_library(&current, lib_nick, entry, source, Resets::default());
    let ok_failures = verify_refresh(
        &[builders::pack_any(
            &original_capture,
            "kiapi.board.types.FootprintInstance",
        )],
        &mut ok_plan,
        false,
    );
    assert!(ok_failures.is_empty(), "{reference}: {ok_failures:?}");

    // All non-solid KiCad stroke styles are accepted and carried into built shapes.
    let (lib_id, _, current) = capture("J1");
    for (token, expected) in [
        ("dash", StrokeLineStyle::SlsDash),
        ("dot", StrokeLineStyle::SlsDot),
        ("dash_dot", StrokeLineStyle::SlsDashdot),
        ("dash_dot_dot", StrokeLineStyle::SlsDashdotdot),
    ] {
        let modified = DASH_MOD.replacen("(type dash)", &format!("(type {token})"), 1);
        if token != "dash" {
            assert_ne!(modified, DASH_MOD);
        }
        let root = copperpour_sexp::parse_sexp(&modified).unwrap();
        assert_eq!(unsupported_features(&root).unwrap(), Vec::<String>::new());
        let (updated, domains) = refresh(&current, lib_id, &modified, Resets::default());
        if token == "dash" {
            assert_eq!(domains, BTreeSet::new());
        } else {
            assert_eq!(
                domains,
                BTreeSet::from([ChangedDomain::Graphics]),
                "{token}"
            );
        }
        let has_style = updated
            .definition
            .unwrap()
            .items
            .iter()
            .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
            .filter_map(|item| {
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).ok()
            })
            .any(|shape| {
                shape
                    .shape
                    .and_then(|s| s.attributes)
                    .and_then(|a| a.stroke)
                    .is_some_and(|s| s.style == expected as i32)
            });
        assert!(
            has_style,
            "built footprint should carry stroke style {token}"
        );
    }
}

/// Footprint `(private_layers ...)` is preserved across front and back
/// refreshes, plans `metadata` when changed, and fails readback if dropped.
#[test]
fn footprint_private_layers_plan_apply_and_verify_on_readback() {
    for (reference, expected_layers) in [
        ("K1", vec![BoardLayer::BlUser6 as i32]),
        ("K10", vec![BoardLayer::BlUser6 as i32]),
        (
            "K2",
            vec![BoardLayer::BlUser2 as i32, BoardLayer::BlUser6 as i32],
        ),
    ] {
        let (lib_id, source, mut current) = capture(reference);
        current.definition.as_mut().unwrap().private_layers.clear();

        let (updated, domains) = refresh(&current, lib_id, source, Resets::default());
        assert_eq!(
            domains,
            BTreeSet::from([ChangedDomain::Metadata]),
            "{reference}"
        );
        assert_eq!(
            updated.definition.as_ref().unwrap().private_layers,
            expected_layers,
            "{reference}"
        );

        let (lib_nick, entry) = lib_id.split_once(':').unwrap();
        let mut plan = plan_with_library(&current, lib_nick, entry, source, Resets::default());
        assert_eq!(plan.status, PlanStatus::Ready, "{reference}");
        let failures = verify_refresh(
            &[builders::pack_any(
                &current,
                "kiapi.board.types.FootprintInstance",
            )],
            &mut plan,
            false,
        );
        assert_eq!(
            failures.len(),
            1,
            "{reference} dropped private_layers must fail readback"
        );
        assert!(
            failures[0].1.contains("Metadata"),
            "{reference}: {}",
            failures[0].1
        );
    }
}

/// Parser edge cases and malformed refusals for `clearance`, `private_layers`,
/// and graphic stroke `type`, all derived from KiCad-authored fixtures.
#[test]
fn c3_parser_edge_cases_and_malformed_clauses() {
    // Legacy file version (<= ZERO_IS_INHERITED): (clearance 0) means inherited (None).
    let legacy_zero = VARIANTS_MOD.replacen("(version 20260206)", "(version 20240108)", 1);
    assert_ne!(legacy_zero, VARIANTS_MOD);
    let legacy_root = copperpour_sexp::parse_sexp(&legacy_zero).unwrap();
    assert_eq!(footprint_clearance(&legacy_root).unwrap(), None);

    // Duplicate (clearance ...) keeps the last value, as KiCad's parser does.
    let dup_clearance =
        CLEARANCE_MOD.replacen("(clearance 0.2)", "(clearance 0.1)\n\t(clearance 0.35)", 1);
    let dup_root = copperpour_sexp::parse_sexp(&dup_clearance).unwrap();
    assert_eq!(
        footprint_clearance(&dup_root).unwrap().map(|d| d.value_nm),
        Some(350_000)
    );

    // Malformed footprint clearance clauses are refused.
    for bad in [
        "(clearance)",
        "(clearance 0.1 0.2)",
        "(clearance nope)",
        "(clearance NaN)",
        "(clearance inf)",
        "(clearance 100000)",
    ] {
        let source = CLEARANCE_MOD.replacen("(clearance 0.2)", bad, 1);
        let root = copperpour_sexp::parse_sexp(&source).unwrap();
        assert!(footprint_clearance(&root).is_err(), "{bad}");
        assert!(
            parse_library_footprint("Test:Bad", &source).is_err(),
            "{bad}"
        );
    }

    // Unsorted/duplicate private_layers normalize to sorted unique BoardLayer IDs.
    let unsorted = PRIVATE_LAYERS_MOD.replacen(
        "(private_layers \"User.6\")",
        "(private_layers \"User.6\" \"User.2\" \"User.6\")",
        1,
    );
    let unsorted_root = copperpour_sexp::parse_sexp(&unsorted).unwrap();
    assert_eq!(
        footprint_private_layers(&unsorted_root).unwrap(),
        vec![BoardLayer::BlUser2 as i32, BoardLayer::BlUser6 as i32]
    );

    // Duplicate (private_layers ...) keeps the last clause, matching KiCad.
    let dup_pl = PRIVATE_LAYERS_MOD.replacen(
        "(private_layers \"User.6\")",
        "(private_layers \"User.1\")\n\t(private_layers \"User.6\")",
        1,
    );
    let dup_pl_root = copperpour_sexp::parse_sexp(&dup_pl).unwrap();
    assert_eq!(
        footprint_private_layers(&dup_pl_root).unwrap(),
        vec![BoardLayer::BlUser6 as i32]
    );

    // Empty (private_layers) is valid and empty.
    let empty_pl =
        PRIVATE_LAYERS_MOD.replacen("(private_layers \"User.6\")", "(private_layers)", 1);
    let empty_root = copperpour_sexp::parse_sexp(&empty_pl).unwrap();
    assert_eq!(
        footprint_private_layers(&empty_root).unwrap(),
        Vec::<i32>::new()
    );

    // Malformed private_layers (nested list or unknown layer name) are refused.
    for bad in [
        "(private_layers (User.6))",
        "(private_layers \"NotALayer\")",
    ] {
        let source = PRIVATE_LAYERS_MOD.replacen("(private_layers \"User.6\")", bad, 1);
        let root = copperpour_sexp::parse_sexp(&source).unwrap();
        assert!(footprint_private_layers(&root).is_err(), "{bad}");
        assert!(
            parse_library_footprint("Test:Bad", &source).is_err(),
            "{bad}"
        );
    }
}

/// Live placement (`PreparedFootprintPlacement`) carries `copper_clearance`,
/// `private_layers`, and `IpcLineStyle::Dash` with no `not_carried` items.
#[test]
fn live_placement_carries_c3_metadata() {
    let carried = CarriedByKiCad {
        fields_10_0_7: true,
        net_ties: true,
    };

    let clearance_place = PreparedFootprintPlacement::from_library(
        CLEARANCE_MOD,
        "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm",
        "U1",
        Some("HTSSOP"),
        10.0,
        10.0,
        0.0,
        "F.Cu",
        None,
    )
    .unwrap();
    assert!(clearance_place.not_carried(None).is_empty());
    let u1 = FootprintInstance::decode(
        clearance_place
            .ipc_item(
                "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm",
                "U1",
                10.0,
                10.0,
                carried,
            )
            .unwrap()
            .value
            .as_slice(),
    )
    .unwrap();
    assert_eq!(
        u1.overrides
            .and_then(|o| o.copper_clearance)
            .map(|d| d.value_nm),
        Some(200_000)
    );

    let private_place = PreparedFootprintPlacement::from_library(
        PRIVATE_LAYERS_MOD,
        "Relay_THT:Relay_SPDT_Fujitsu_FTR-LYCA005x_FormC_Vertical",
        "K1",
        Some("Relay"),
        20.0,
        20.0,
        0.0,
        "F.Cu",
        None,
    )
    .unwrap();
    assert!(private_place.not_carried(None).is_empty());
    let k1 = FootprintInstance::decode(
        private_place
            .ipc_item(
                "Relay_THT:Relay_SPDT_Fujitsu_FTR-LYCA005x_FormC_Vertical",
                "K1",
                20.0,
                20.0,
                carried,
            )
            .unwrap()
            .value
            .as_slice(),
    )
    .unwrap();
    assert_eq!(
        k1.definition.unwrap().private_layers,
        vec![BoardLayer::BlUser6 as i32]
    );

    let dash_place = PreparedFootprintPlacement::from_library(
        DASH_MOD,
        "Connector_Card:SD_Card_Device_16mm_SlotDepth",
        "J1",
        Some("SD"),
        30.0,
        30.0,
        0.0,
        "F.Cu",
        None,
    )
    .unwrap();
    assert!(dash_place.not_carried(None).is_empty());
    let j1 = FootprintInstance::decode(
        dash_place
            .ipc_item(
                "Connector_Card:SD_Card_Device_16mm_SlotDepth",
                "J1",
                30.0,
                30.0,
                carried,
            )
            .unwrap()
            .value
            .as_slice(),
    )
    .unwrap();
    let has_dash = j1
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
        .filter_map(|item| {
            kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).ok()
        })
        .any(|shape| {
            shape
                .shape
                .and_then(|s| s.attributes)
                .and_then(|a| a.stroke)
                .is_some_and(|s| s.style == StrokeLineStyle::SlsDash as i32)
        });
    assert!(has_dash, "placed footprint should carry dashed stroke");
}
