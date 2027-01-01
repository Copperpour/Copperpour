use super::*;

/// Real `kicad-cli pcb drc --format json` output (KiCAD 10.0.0, schema
/// https://schemas.kicad.org/drc.v1.json), captured from the bundled
/// `ecc83-pp` demo with its track segments removed so KiCad would actually
/// report unconnected items. Trimmed to two entries per category; nothing
/// is reshaped.
fn real_report() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../copperpour-core/tests/fixtures/drc_report_kicad10.json"
    ))
    .unwrap()
}

/// The whole point of #245: `unconnected_items` is where an unrouted net
/// is reported, it carries severity `error`, and only
/// `violations` was read — so this board came back with zero errors.
#[test]
fn unconnected_items_are_part_of_the_result() {
    let report = parse_drc_report(&real_report()).unwrap();

    assert_eq!(report.violations.len(), 2);
    assert_eq!(report.unconnected_items.as_ref().unwrap().len(), 2);
    assert_eq!(report.schematic_parity.as_ref().unwrap().len(), 0);
    assert_eq!(report.all().count(), 4);

    // Reading `violations` alone would have said zero.
    assert_eq!(report.error_count(), 2);
    assert!(
        report
            .unconnected_items
            .as_ref()
            .unwrap()
            .iter()
            .all(|v| v.severity == "error")
    );
}

/// KiCad lists the checks a run had switched off under `ignored_checks`,
/// each with its key and description. They are read as KiCad wrote them,
/// in its order.
#[test]
fn the_checks_kicad_ignored_are_read_from_the_report() {
    let report = parse_drc_report(&real_report()).unwrap();

    let ignored = report.ignored_checks.expect("KiCad 10 writes the list");
    assert_eq!(
        ignored
            .iter()
            .map(|check| check.key.as_str())
            .collect::<Vec<_>>(),
        [
            "missing_courtyard",
            "tuning_profile_track_geometries",
            "footprint_filters_mismatch",
            "footprint_type_mismatch"
        ]
    );
    assert_eq!(ignored[0].description, "Footprint has no courtyard defined");
}

/// The scoping control for #541: `pcb drc` has its own report writer and
/// never carried the ÷100 defect, so its coordinates must reach the caller
/// exactly as KiCad wrote them. This fixture is a real KiCad 10.0.0
/// report, a version the ERC correction *does* apply to, so a correction
/// that leaked out of the ERC reader would move these numbers.
#[test]
fn drc_coordinates_are_never_rescaled() {
    let raw = real_report();
    let report = parse_drc_report(&raw).unwrap();

    let expected = |index: usize| {
        let pos = &raw["violations"][index]["items"][0]["pos"];
        (pos["x"].as_f64().unwrap(), pos["y"].as_f64().unwrap())
    };
    // Restated from the fixture, which is KiCad's own output: the board's
    // first violation sits at these millimetres.
    assert_eq!(expected(0), (121.285, 136.525));

    for (index, violation) in report.violations.iter().enumerate() {
        let pos = violation.pos.as_ref().expect("items[0].pos");
        assert_eq!((pos.x, pos.y), expected(index));
    }
    for violation in report.all() {
        for item in &violation.items {
            let pos = item.pos.as_ref().expect("every item here has one");
            assert!(
                pos.x > 1.0 && pos.y > 1.0,
                "a scaled coordinate would be two orders of magnitude smaller: {pos:?}"
            );
            assert!(
                item.kicad_reported_pos.is_none(),
                "withholding is an ERC-only state"
            );
        }
    }
}

/// KiCad reports a position per *involved item*, not one per violation.
/// Reading a top-level `pos` — which the schema has never had — made every
/// position `null`, and the rule key was dropped entirely, leaving the
/// caller with prose they cannot act on.
#[test]
fn a_violation_carries_its_rule_key_and_a_real_position() {
    let report = parse_drc_report(&real_report()).unwrap();
    let first = &report.violations[0];

    assert!(
        !first.rule.is_empty(),
        "the rule key is what you fix or waive"
    );
    let pos = first
        .pos
        .as_ref()
        .expect("position comes from items[0].pos");
    assert!(pos.x != 0.0 || pos.y != 0.0);

    let unconnected = &report.unconnected_items.as_ref().unwrap()[0];
    assert_eq!(unconnected.rule, "unconnected_items");
    assert!(unconnected.pos.is_some());
}

/// `unconnected_items` says "Missing connection between items" and nothing
/// else; the pads and the net live in the items, so dropping them left the
/// caller with "something, somewhere, is unrouted".
#[test]
fn a_violation_keeps_every_item_it_names() {
    let report = parse_drc_report(&real_report()).unwrap();
    let unconnected = &report.unconnected_items.as_ref().unwrap()[0];

    assert_eq!(unconnected.description, "Missing connection between items");
    assert_eq!(unconnected.items.len(), 2);
    assert_eq!(
        unconnected.items[0].description,
        "PTH pad 1 [Net-(P3-P1)] of C1"
    );
    assert_eq!(
        unconnected.items[1].description,
        "PTH pad 1 [Net-(P3-P1)] of P3"
    );
    assert!(unconnected.items.iter().all(|item| item.uuid.is_some()));
    assert!(unconnected.items.iter().all(|item| item.pos.is_some()));

    // The violation's own position stays the first item's.
    let pos = unconnected.pos.as_ref().unwrap();
    let first = unconnected.items[0].pos.as_ref().unwrap();
    assert_eq!((pos.x, pos.y), (first.x, first.y));
}

/// The two `silk_edge_clearance` violations share a severity, a rule, a
/// description and a first-item position. Without the items they serialise
/// identically, and a caller cannot tell there are two problems.
#[test]
fn two_violations_alike_but_for_their_items_stay_distinguishable() {
    let report = parse_drc_report(&real_report()).unwrap();
    let (first, second) = (&report.violations[0], &report.violations[1]);

    assert_eq!(first.rule, second.rule);
    assert_eq!(first.description, second.description);
    assert_eq!(
        serde_json::to_value(&first.items[0]).unwrap(),
        serde_json::to_value(&second.items[0]).unwrap()
    );
    assert_ne!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(second).unwrap(),
        "two different problems must not serialise byte-identically"
    );
}

/// A report missing `violations` is not a DRC report. Defaulting it to an
/// empty list renders as a clean board, which is the failure this change
/// exists to remove.
#[test]
fn a_report_without_violations_is_an_error_not_a_clean_board() {
    let error = parse_drc_report(&serde_json::json!({ "source": "x.kicad_pcb" }))
        .expect_err("a report with no violations array is not a result");
    assert!(format!("{error:#}").contains("violations"));
}

/// A kicad-cli that does not report a category must read as `None`, never
/// as zero: "none found" and "never asked" are different answers, and only
/// one of them justifies calling a board clean.
#[test]
fn an_unreported_category_is_absent_not_zero() {
    let report = parse_drc_report(&serde_json::json!({ "violations": [] })).unwrap();
    assert!(report.unconnected_items.is_none());
    assert!(report.schematic_parity.is_none());
    assert_eq!(
        report.missing_categories(),
        vec!["unconnected_items", "schematic_parity"]
    );
}

/// #516: the parity test is opt-in on the kicad-cli side. Without the flag
/// KiCad writes the key as an empty array, which #245's parser correctly
/// read as a checked zero — so the flag must be on every invocation, and
/// this pins it at the argv level, where it disappeared.
#[test]
fn drc_always_asks_kicad_for_schematic_parity() {
    for (refill, excluded, severity) in [
        (false, ExcludedFindings::Omit, None),
        (true, ExcludedFindings::Omit, None),
        (false, ExcludedFindings::Only, Some("--severity-exclusions")),
        (true, ExcludedFindings::Include, Some("--severity-all")),
        (
            true,
            ExcludedFindings::IncludeWithEachTrackError,
            Some("--severity-all"),
        ),
    ] {
        let args = drc_args(
            "/out/board.drc.json",
            refill,
            excluded,
            true,
            "/in/board.kicad_pcb",
        );
        let flag = args
            .iter()
            .position(|argument| *argument == "--schematic-parity")
            .expect("--schematic-parity is sent");
        // Flags before the positional input file, as kicad-cli expects.
        assert_eq!(args.last(), Some(&"/in/board.kicad_pcb"));
        assert!(flag < args.len() - 1);
        assert_eq!(args.contains(&"--refill-zones"), refill);
        let asked = args.iter().find(|arg| arg.starts_with("--severity"));
        assert_eq!(asked.copied(), severity);
        assert_eq!(
            args.contains(&"--all-track-errors"),
            excluded == ExcludedFindings::IncludeWithEachTrackError
        );
        assert_eq!(&args[..2], ["pcb", "drc"]);
    }
    let args = drc_args(
        "/out/board.drc.json",
        true,
        ExcludedFindings::Omit,
        false,
        "/in/board.kicad_pcb",
    );
    assert!(!args.contains(&"--schematic-parity"), "{args:?}");
    assert_eq!(args.last(), Some(&"/in/board.kicad_pcb"));
}

const NOT_RUN_STDERR: &str = "Failed to fetch schematic netlist for parity tests.\n\
                                   Schematic parity tests require a fully annotated schematic.\n";

/// KiCad 10.0.8's German catalog (`translation/pofiles/de.po`) for the two
/// lines of [`NOT_RUN_STDERR`]: what a German KiCad prints instead.
const NOT_RUN_STDERR_DE: &str = "Konnte Schaltplannetzliste für Paritätstests nicht abrufen.\n\
         Schaltplan-Paritätstest benötigt einen vollständig annotierten Schaltplan.\n";

/// Measured on KiCad 10: no root schematic for the board's project → exit
/// 0, KiCad's statement on stderr, `"schematic_parity": []`. It must come
/// back as "not checked", with the root it would have read, in whatever
/// language KiCad wrote the statement (#1355).
#[test]
fn an_empty_parity_array_without_the_root_schematic_is_unchecked_in_any_language() {
    let tmp = tempfile::tempdir().unwrap();
    let pcb = tmp.path().join("lone.kicad_pcb");
    for stderr in [NOT_RUN_STDERR_DE, NOT_RUN_STDERR] {
        let mut report = parse_drc_report(&real_report()).unwrap();
        assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));

        apply_parity_evidence(&mut report, stderr, &pcb);

        assert!(report.schematic_parity.is_none(), "{stderr}");
        assert!(report.missing_categories().contains(&"schematic_parity"));
        let reason = report.schematic_parity_diagnostic.as_deref().unwrap();
        assert!(
            reason.contains("did not run the schematic parity test"),
            "{reason}"
        );
        assert!(reason.contains("lone.kicad_sch"), "{reason}");
        assert!(reason.contains("does not exist"), "{reason}");
        // The other categories are untouched.
        assert_eq!(report.violations.len(), 2);
        assert_eq!(report.unconnected_items.as_ref().map(Vec::len), Some(2));
    }
}

/// A non-empty array is KiCad's evidence and survives whatever the lookup
/// says — even a stderr that claims the test did not run.
#[test]
fn a_non_empty_parity_array_is_kept_whatever_the_lookup_says() {
    let mut raw = real_report();
    raw["schematic_parity"] = raw["violations"].clone();
    let mut report = parse_drc_report(&raw).unwrap();
    assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(2));

    apply_parity_evidence(
        &mut report,
        NOT_RUN_STDERR,
        Path::new("/nowhere/lone.kicad_pcb"),
    );

    assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(2));
    assert!(report.schematic_parity_diagnostic.is_none());
    assert!(!report.missing_categories().contains(&"schematic_parity"));
}

/// With the root schematic present, an empty array is a real checked zero
/// unless KiCad states the parity test did not run (its netlist did not
/// parse).
#[test]
fn with_the_root_present_only_kicads_statement_makes_an_empty_array_unchecked() {
    let tmp = tempfile::tempdir().unwrap();
    let pcb = tmp.path().join("board.kicad_pcb");
    std::fs::copy(
        crate::test_support::core_fixture("schematic_page_fit_custom_sheet_kicad10.kicad_sch"),
        pcb.with_extension("kicad_sch"),
    )
    .unwrap();

    let mut report = parse_drc_report(&real_report()).unwrap();
    apply_parity_evidence(&mut report, "", &pcb);
    assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
    assert!(report.schematic_parity_diagnostic.is_none());

    let mut report = parse_drc_report(&real_report()).unwrap();
    apply_parity_evidence(&mut report, NOT_RUN_STDERR, &pcb);
    assert!(report.schematic_parity.is_none());
    let reason = report.schematic_parity_diagnostic.as_deref().unwrap();
    assert!(reason.contains("exists but could not be read"), "{reason}");
}

/// A kicad-cli that never reported the category stays "not reported" and
/// gains no diagnostic claiming a schematic was missing.
#[test]
fn a_missing_parity_category_is_left_alone() {
    let mut report = parse_drc_report(&serde_json::json!({ "violations": [] })).unwrap();

    apply_parity_evidence(&mut report, NOT_RUN_STDERR, Path::new("/x/board.kicad_pcb"));

    assert!(report.schematic_parity.is_none());
    assert!(report.schematic_parity_diagnostic.is_none());
}

/// The root the parity test reads is the board's own project's, through
/// the project↔root stem relation; a project of another name beside the
/// board is not it (measured: KiCad does not consult it).
#[test]
fn the_parity_root_is_the_boards_own_project_root() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("ecc83-pp.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    std::fs::write(tmp.path().join("ecc83-pp.kicad_pro"), "{}").unwrap();
    std::fs::write(tmp.path().join("ecc83-pp.kicad_sch"), "(kicad_sch)").unwrap();
    std::fs::write(tmp.path().join("other.kicad_pro"), "{}").unwrap();
    std::fs::write(tmp.path().join("other.kicad_sch"), "(kicad_sch)").unwrap();

    let root = parity_root_schematic(&board);
    assert_eq!(root, tmp.path().join("ecc83-pp.kicad_sch"));
    assert!(root.is_file());

    let legacy = board.with_extension("sch");
    std::fs::File::create(&legacy).unwrap();
    assert_eq!(parity_root_schematic(&board), root);
    std::fs::remove_file(root).unwrap();
    assert_eq!(parity_root_schematic(&board), legacy);

    let renamed = tmp.path().join("renamed.kicad_pcb");
    let root = parity_root_schematic(&renamed);
    assert_eq!(root, tmp.path().join("renamed.kicad_sch"));
    assert!(
        !root.is_file(),
        "another project's root is not this board's"
    );
}

/// Live, against KiCad's own ecc83 demo: with its schematic beside the
/// board the parity test reports real `footprint_symbol_mismatch` items
/// (six on KiCad 10.0), and the same board copied alone reports the
/// category as unchecked, not zero.
///
///     KICAD_CLI=C:/KiCad/10.0/bin/kicad-cli.exe \
///     KICAD_DEMOS=C:/KiCad/10.0/share/kicad/demos \
///     cargo test -p copperpour-tool-api --lib drc_parse_tests::live -- --ignored --nocapture
#[tokio::test]
#[ignore = "needs a real kicad-cli and the bundled KiCad demos"]
async fn live_parity_is_checked_when_the_schematic_is_beside_the_board() {
    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
    let demos = std::env::var("KICAD_DEMOS")
        .unwrap_or_else(|_| "C:/KiCad/10.0/share/kicad/demos".to_string());
    let demo = Path::new(&demos).join("ecc83");
    let tmp = tempfile::tempdir().unwrap();

    let with_sch = tmp.path().join("with_sch");
    std::fs::create_dir(&with_sch).unwrap();
    for name in [
        "ecc83-pp.kicad_pcb",
        "ecc83-pp.kicad_sch",
        "ecc83-pp.kicad_pro",
        "ecc83-pp.kicad_sym",
        "fp-lib-table",
    ] {
        std::fs::copy(demo.join(name), with_sch.join(name)).unwrap();
    }
    let report = run_drc(&cli, &with_sch.join("ecc83-pp.kicad_pcb"), false)
        .await
        .expect("kicad-cli pcb drc on the demo with its schematic");
    let parity = report.schematic_parity.as_ref().expect("parity checked");
    assert!(!parity.is_empty(), "KiCad's own demo has parity findings");
    assert!(parity.iter().any(|v| v.rule == "footprint_symbol_mismatch"));
    assert!(report.schematic_parity_diagnostic.is_none());

    let lone = tmp.path().join("lone");
    std::fs::create_dir(&lone).unwrap();
    std::fs::copy(
        demo.join("ecc83-pp.kicad_pcb"),
        lone.join("ecc83-pp.kicad_pcb"),
    )
    .unwrap();
    let report = run_drc(&cli, &lone.join("ecc83-pp.kicad_pcb"), false)
        .await
        .expect("kicad-cli pcb drc on the lone board");
    assert!(report.schematic_parity.is_none());
    assert!(report.missing_categories().contains(&"schematic_parity"));
    assert!(
        report
            .schematic_parity_diagnostic
            .as_deref()
            .is_some_and(|reason| reason.contains("does not exist"))
    );

    // A project of another name beside the board is not consulted.
    let renamed = tmp.path().join("renamed");
    std::fs::create_dir(&renamed).unwrap();
    for name in [
        "ecc83-pp.kicad_pro",
        "ecc83-pp.kicad_sch",
        "ecc83-pp.kicad_sym",
        "fp-lib-table",
    ] {
        std::fs::copy(demo.join(name), renamed.join(name)).unwrap();
    }
    std::fs::copy(
        demo.join("ecc83-pp.kicad_pcb"),
        renamed.join("other.kicad_pcb"),
    )
    .unwrap();
    let report = run_drc(&cli, &renamed.join("other.kicad_pcb"), false)
        .await
        .expect("kicad-cli pcb drc on the renamed board");
    assert!(report.schematic_parity.is_none());
    assert!(
        report
            .schematic_parity_diagnostic
            .as_deref()
            .is_some_and(|reason| reason.contains("other.kicad_sch"))
    );
}
