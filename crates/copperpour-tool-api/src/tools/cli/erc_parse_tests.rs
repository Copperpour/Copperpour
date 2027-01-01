use super::*;

fn erc_cli(
    dir: &Path,
    stem: &str,
    observed_path: &Path,
    report: Option<&str>,
    exit_code: i32,
) -> PathBuf {
    let observed = observed_path.display();
    let unix_report = report
        .map(|contents| format!("printf '%s' '{contents}' > \"$4\"\n"))
        .unwrap_or_default();
    let windows_report = report
        .map(|contents| format!("> \"%~4\" echo {contents}\r\n"))
        .unwrap_or_default();
    test_support::write_script(
        dir,
        stem,
        &format!("#!/bin/sh\nprintf '%s' \"$4\" > \"{observed}\"\n{unix_report}exit {exit_code}\n"),
        &format!(
            "@echo off\r\n> \"{observed}\" echo %~4\r\n{windows_report}exit /b {exit_code}\r\n"
        ),
    )
}

/// A report kicad-cli could write for a schematic with nothing wrong.
/// No character in it is special to `cmd.exe`'s `echo`.
const CLEAN_REPORT: &str = r#"{"sheets":[{"path":"/","violations":[]}]}"#;

fn assert_empty(directory: &Path) {
    assert_eq!(
        std::fs::read_dir(directory).unwrap().count(),
        0,
        "temporary ERC directory should contain no artifacts"
    );
}

/// Shape produced by `kicad-cli sch erc --format json` (KiCAD 10.0.3,
/// schema https://schemas.kicad.org/erc.v1.json), trimmed to the fields
/// the parser touches. Captured from a real run on a 2-resistor divider.
fn real_report() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://schemas.kicad.org/erc.v1.json",
        "coordinate_units": "mm",
        "kicad_version": "10.0.3",
        "sheets": [
            {
                "path": "/",
                "uuid_path": "/14ad3364-2bf7-4e0f-ab6e-27bd0021e859",
                "violations": [
                    {
                        "description": "Pin not connected",
                        "items": [
                            {
                                "description": "Symbol R1 Pin 1 [Passive, Line]",
                                "pos": { "x": 1.0033, "y": 0.762 },
                                "uuid": "bf26e4e8-972e-4f6c-8144-fe6b3fdd68ad"
                            }
                        ],
                        "severity": "error",
                        "type": "pin_not_connected"
                    },
                    {
                        "description": "Pin not connected",
                        "items": [
                            {
                                "description": "Symbol R2 Pin 2 [Passive, Line]",
                                "pos": { "x": 1.0033, "y": 1.143 },
                                "uuid": "da98d3c5-aa74-4df3-8151-0d6e1e166975"
                            }
                        ],
                        "severity": "warning",
                        "type": "pin_not_connected"
                    },
                    {
                        "description": "Pins of type Power output and Power output are connected",
                        "items": [
                            {
                                "description": "Symbol #PWR031 Pin 1 [Power output, Line]",
                                "pos": { "x": 1.4351, "y": 0.889 },
                                "uuid": "0f7ec4d9-8a03-4a2f-8f9c-3d8f3f4e1c22"
                            },
                            {
                                "description": "Symbol U2 Pin 5 [VOUT, Power output, Line]",
                                "pos": { "x": 1.6002, "y": 1.016 },
                                "uuid": "5b6a1f42-2c17-4f0b-9a6e-8c3f7d21e0a4"
                            }
                        ],
                        "severity": "error",
                        "type": "pin_to_pin"
                    }
                ]
            }
        ]
    })
}

#[tokio::test]
async fn erc_report_never_touches_the_project_directory() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let schematic = project.path().join("clock.kicad_sch");
    let legacy_report = schematic.with_extension("erc.json");
    std::fs::write(&schematic, "(kicad_sch)").unwrap();
    std::fs::write(&legacy_report, b"user-owned report").unwrap();

    let observed = control.path().join("observed.txt");
    let cli = erc_cli(
        control.path(),
        "erc-success",
        &observed,
        Some(CLEAN_REPORT),
        0,
    );

    #[cfg(unix)]
    let original_permissions = {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(project.path()).unwrap().permissions();
        let mut read_only = original.clone();
        read_only.set_mode(0o555);
        std::fs::set_permissions(project.path(), read_only).unwrap();
        original
    };

    let result =
        run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path())).await;

    #[cfg(unix)]
    std::fs::set_permissions(project.path(), original_permissions).unwrap();

    assert!(result.unwrap().violations.is_empty());
    assert_eq!(std::fs::read(&legacy_report).unwrap(), b"user-owned report");
    let report_path = PathBuf::from(std::fs::read_to_string(observed).unwrap().trim());
    assert!(report_path.starts_with(scratch.path()));
    assert_ne!(report_path.parent(), Some(project.path()));
    assert!(!report_path.exists(), "temporary report should be removed");
    assert_empty(scratch.path());
}

#[tokio::test]
async fn concurrent_erc_runs_use_distinct_report_paths() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let schematic = project.path().join("clock.kicad_sch");
    std::fs::write(&schematic, "(kicad_sch)").unwrap();

    let observed_a = control.path().join("observed-a.txt");
    let observed_b = control.path().join("observed-b.txt");
    let cli_a = erc_cli(control.path(), "erc-a", &observed_a, Some(CLEAN_REPORT), 0);
    let cli_b = erc_cli(control.path(), "erc-b", &observed_b, Some(CLEAN_REPORT), 0);

    let (result_a, result_b) = tokio::join!(
        run_erc_with_temp_root(cli_a.to_str().unwrap(), &schematic, Some(scratch.path())),
        run_erc_with_temp_root(cli_b.to_str().unwrap(), &schematic, Some(scratch.path()))
    );
    result_a.unwrap();
    result_b.unwrap();

    let path_a = PathBuf::from(std::fs::read_to_string(observed_a).unwrap().trim());
    let path_b = PathBuf::from(std::fs::read_to_string(observed_b).unwrap().trim());
    assert_ne!(path_a, path_b);
    assert!(path_a.starts_with(scratch.path()));
    assert!(path_b.starts_with(scratch.path()));
    assert_empty(scratch.path());
}

#[tokio::test]
async fn temporary_report_is_cleaned_after_cli_and_parse_failures() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let schematic = project.path().join("clock.kicad_sch");
    std::fs::write(&schematic, "(kicad_sch)").unwrap();

    let failed_cli = erc_cli(
        control.path(),
        "erc-fails",
        &control.path().join("failed-path.txt"),
        None,
        7,
    );
    run_erc_with_temp_root(
        failed_cli.to_str().unwrap(),
        &schematic,
        Some(scratch.path()),
    )
    .await
    .expect_err("CLI failure must be returned");
    assert_empty(scratch.path());

    let malformed_cli = erc_cli(
        control.path(),
        "erc-malformed",
        &control.path().join("malformed-path.txt"),
        Some("not-json"),
        0,
    );
    run_erc_with_temp_root(
        malformed_cli.to_str().unwrap(),
        &schematic,
        Some(scratch.path()),
    )
    .await
    .expect_err("malformed report must be returned");
    assert_empty(scratch.path());
}

#[test]
fn parses_violations_nested_under_sheets() {
    let violations = parse_erc_json(&real_report()).unwrap().violations;
    assert_eq!(
        violations.len(),
        3,
        "must flatten sheets[].violations — a top-level 'violations' key does not exist in ERC reports"
    );
    assert_eq!(violations[0].severity, "error");
    assert!(violations[0].description.contains("Pin not connected"));
    assert!(
        violations[0].description.contains("R1"),
        "description should name the offending item"
    );
    assert_eq!(violations[0].sheet.as_deref(), Some("/"));
    let pos = violations[0].items[0].pos.as_ref().expect("item position");
    // 1.0033 in the report; the fixture was written by KiCad 10.0.3, which
    // is inside the scaled range, so the sheet position is 100.33 mm.
    assert!((pos.x - 100.33).abs() < 1e-9);
    assert_eq!(violations[1].severity, "warning");
}

/// A `pin_to_pin` violation names both conflicting pins, and the second is
/// regularly the one that explains the first — here the regulator output
/// that makes the `PWR_FLAG` redundant. Keeping only `items[0]` sent the
/// caller back to `kicad-cli` by hand.
#[test]
fn every_item_of_a_violation_survives() {
    let conflict = &parse_erc_json(&real_report()).unwrap().violations[2];
    assert_eq!(conflict.items.len(), 2);
    assert!(conflict.items[0].description.contains("#PWR031"));
    let explains = &conflict.items[1];
    assert!(explains.description.contains("U2 Pin 5"));
    assert!((explains.pos.as_ref().expect("item position").y - 101.6).abs() < 1e-9);
    assert_eq!(
        explains.uuid.as_deref(),
        Some("5b6a1f42-2c17-4f0b-9a6e-8c3f7d21e0a4")
    );
}

/// `type` is the addressable key; `description` beside it is prose.
#[test]
fn violations_carry_kicads_rule_key() {
    let violations = parse_erc_json(&real_report()).unwrap().violations;
    assert_eq!(violations[0].rule, "pin_not_connected");
    assert_eq!(violations[2].rule, "pin_to_pin");
}

/// The violation description predates `items` and callers read it, so a
/// second item must not change what it says.
#[test]
fn the_description_still_names_the_first_item_only() {
    let conflict = &parse_erc_json(&real_report()).unwrap().violations[2];
    assert!(conflict.description.contains("#PWR031"));
    assert!(!conflict.description.contains("U2"));
}

/// KiCad omits `pos` and `uuid` on some item kinds; that must not drop the
/// item, whose description is still the only thing naming the offender.
#[test]
fn an_item_without_a_position_is_still_reported() {
    let violations = parse_erc_json(&serde_json::json!({
        "kicad_version": "10.0.6",
        "sheets": [{
            "path": "/",
            "violations": [{
                "description": "Label not connected",
                "items": [{ "description": "Label VIN" }],
                "severity": "warning",
                "type": "label_dangling"
            }]
        }]
    }))
    .unwrap()
    .violations;
    assert_eq!(violations[0].items.len(), 1);
    assert!(violations[0].items[0].pos.is_none());
    assert!(violations[0].items[0].uuid.is_none());
    assert!(violations[0].description.contains("Label VIN"));
}

/// KiCad 10.0.6's own ERC JSON for the committed `single_pin_nets`
/// hierarchy, and — the oracle — its own *text* report of the same run,
/// whose coordinates were never affected. Provenance and the item table
/// are in `erc_coordinate_scale.README.md`.
const AFFECTED_REPORT: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_6.json"
);
const AFFECTED_TEXT_REPORT: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_6.rpt");
/// A KiCad carrying the upstream fix writing the same hierarchy: its JSON
/// report, and that same run's text report. Captured from a build of the
/// 10.0 branch, which is where the fix lives until 10.0.7 ships — see the
/// README for the build and for why its version had to be stamped.
const FIXED_REPORT: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_7.json"
);
const FIXED_TEXT_REPORT: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_0_7.rpt");
/// The same branch build with upstream's version left as it is: it
/// carries the fix but stamps its report `10.0.6`.
const UNRELEASED_BRANCH_REPORT: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/erc_coordinate_scale_kicad10_branch.json"
);

/// The release upstream fixed kicad#25582 in. Restated here as the promise
/// the tests hold Copperpour to, deliberately not read from the constant the
/// implementation gates on.
const FIRST_FIXED_KICAD: &str = "10.0.7";

/// Every `@(x mm, y mm): description` line of a KiCad ERC text report, in
/// file order — which is the order the JSON report lists the same items
/// in. Deliberately parsed here rather than transcribed, so the
/// expectations stay KiCad's numbers.
fn text_report_items(report: &str) -> Vec<(f64, f64, String)> {
    report
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("@(")?;
            let (x, rest) = rest.split_once(" mm, ")?;
            let (y, description) = rest.split_once(" mm): ")?;
            Some((
                x.parse().ok()?,
                y.parse().ok()?,
                description.trim().to_string(),
            ))
        })
        .collect()
}

fn reported_items(violations: &[ErcViolation]) -> Vec<&ReportItem> {
    violations.iter().flat_map(|v| v.items.iter()).collect()
}

/// The whole point of the correction: what `run_erc` reports has to be
/// findable on the sheet, which is what KiCad's own text report says it is.
#[test]
fn an_affected_reports_coordinates_are_put_back_where_kicad_says_they_are() {
    let report = parse_erc_json(&serde_json::from_str(AFFECTED_REPORT).unwrap()).unwrap();
    let oracle = text_report_items(AFFECTED_TEXT_REPORT);
    assert_eq!(oracle.len(), 12, "the text report names 12 items");

    assert_eq!(report.coordinates.status, ErcCoordinateStatus::Corrected);
    assert_eq!(report.coordinates.kicad_version.as_deref(), Some("10.0.6"));
    assert_eq!(report.coordinates.scale_applied, Some(100.0));
    assert!(report.coordinates.reason.contains(FIRST_FIXED_KICAD));

    let items = reported_items(&report.violations);
    assert_eq!(items.len(), oracle.len());
    for (item, (x, y, description)) in items.iter().zip(&oracle) {
        let pos = item
            .pos
            .as_ref()
            .expect("every item in this report has one");
        assert!(
            (pos.x - x).abs() < 1e-9 && (pos.y - y).abs() < 1e-9,
            "{} reported at ({}, {}), text report says ({x}, {y})",
            item.description,
            pos.x,
            pos.y
        );
        assert!(item.kicad_reported_pos.is_none(), "nothing was withheld");
        // KiCad scales the measurement inside its own violation text the
        // same way, and Copperpour does not rewrite KiCad's prose — so the
        // three wire items keep the description KiCad wrote.
        if !description.contains("length") {
            assert_eq!(&item.description, description);
        }
    }
    assert_eq!(
        reported_items(&report.violations)
            .iter()
            .filter(|item| item.description.contains("length 0.1270 mm"))
            .count(),
        3,
        "the scaled-down lengths in KiCad's prose are left alone"
    );
}

/// The fixture is only evidence while it still shows the defect: if a
/// later capture is dropped in unscaled, the test above would pass by
/// doing nothing.
#[test]
fn the_affected_fixture_still_carries_the_defect() {
    let raw: serde_json::Value = serde_json::from_str(AFFECTED_REPORT).unwrap();
    let first = &raw["sheets"][0]["violations"][0]["items"][0]["pos"];
    assert_eq!(first["x"].as_f64(), Some(0.6985));
    assert_eq!(first["y"].as_f64(), Some(1.8034));
    let (x, y, _) = text_report_items(AFFECTED_TEXT_REPORT)[0].clone();
    assert_eq!((x, y), (69.85, 180.34));
}

/// A fixed KiCad's numbers are already right; touching them would be the
/// same bug with the sign flipped.
#[test]
fn a_fixed_kicads_coordinates_are_passed_through_untouched() {
    let raw: serde_json::Value = serde_json::from_str(FIXED_REPORT).unwrap();
    let report = parse_erc_json(&raw).unwrap();

    assert_eq!(report.coordinates.status, ErcCoordinateStatus::Verbatim);
    assert_eq!(
        report.coordinates.kicad_version.as_deref(),
        Some(FIRST_FIXED_KICAD)
    );
    assert_eq!(report.coordinates.scale_applied, None);

    // Two oracles, neither of them this crate. The fixed JSON report has
    // to agree with the text report of its own run — same binary, but a
    // writer the fix did not touch — and with the 10.0.6 text report,
    // written months earlier by a different binary. Nothing but the true
    // geometry satisfies both.
    let own_oracle = text_report_items(FIXED_TEXT_REPORT);
    let affected_oracle = text_report_items(AFFECTED_TEXT_REPORT);
    assert_eq!(
        own_oracle, affected_oracle,
        "the fix did not touch the text writer, so both releases report the same geometry"
    );

    let items = reported_items(&report.violations);
    assert_eq!(items.len(), own_oracle.len());
    for (item, (x, y, _)) in items.iter().zip(&own_oracle) {
        let pos = item
            .pos
            .as_ref()
            .expect("every item in this report has one");
        assert!((pos.x - x).abs() < 1e-9 && (pos.y - y).abs() < 1e-9);
        assert!(item.kicad_reported_pos.is_none());
    }
}

/// Known limitation, outside the supported contract by maintainer decision
/// on #541: only released builds are covered. An unreleased 10.0-branch
/// build writes true coordinates but stamps them `10.0.6`, so they are
/// scaled like an affected release. Pinned so the limit cannot change
/// unnoticed in either direction.
#[test]
fn an_unreleased_branch_build_stamped_as_the_affected_release_is_scaled() {
    let raw: serde_json::Value = serde_json::from_str(UNRELEASED_BRANCH_REPORT).unwrap();
    assert_eq!(raw["kicad_version"], "10.0.6");
    let report = parse_erc_json(&raw).unwrap();
    assert_eq!(report.coordinates.status, ErcCoordinateStatus::Corrected);
    assert_eq!(report.coordinates.scale_applied, Some(100.0));

    let oracle = text_report_items(AFFECTED_TEXT_REPORT);
    let items = reported_items(&report.violations);
    assert_eq!(items.len(), oracle.len());
    for (item, (x, y, _)) in items.iter().zip(&oracle) {
        let pos = item
            .pos
            .as_ref()
            .expect("every item in this report has one");
        assert!(
            (pos.x - x * 100.0).abs() < 1e-6 && (pos.y - y * 100.0).abs() < 1e-6,
            "{} reported at ({}, {}), expected 100x the true ({x}, {y})",
            item.description,
            pos.x,
            pos.y
        );
    }
}

/// Three ways a version cannot be placed against the fix. None of them may
/// produce a location — a coordinate that might be 100× out cannot be told
/// from a true one by the caller — and all of them keep KiCad's own number.
#[test]
fn an_unclassifiable_version_withholds_the_location_and_keeps_kicads_number() {
    let mut raw: serde_json::Value = serde_json::from_str(AFFECTED_REPORT).unwrap();
    for version in [
        serde_json::Value::Null,
        // A development build of the branch the fix landed on mid-cycle:
        // it reached master and 10.0 on the same day, so 10.99 alone
        // cannot date the build.
        serde_json::json!("10.99.0"),
        serde_json::json!("10.0"),
        serde_json::json!("10.0.6-rc1"),
    ] {
        match &version {
            serde_json::Value::Null => {
                raw.as_object_mut().unwrap().remove("kicad_version");
            }
            version => raw["kicad_version"] = version.clone(),
        }

        let report = parse_erc_json(&raw).unwrap();
        assert_eq!(
            report.coordinates.status,
            ErcCoordinateStatus::Withheld,
            "{version:?}"
        );
        assert_eq!(report.coordinates.scale_applied, None, "{version:?}");
        assert!(
            report.coordinates.reason.contains("kicad_reported_x"),
            "the reason has to say where the number went: {}",
            report.coordinates.reason
        );

        for item in reported_items(&report.violations) {
            assert!(item.pos.is_none(), "{version:?}");
        }
        let first = reported_items(&report.violations)[0]
            .kicad_reported_pos
            .expect("KiCad's own number is kept for diagnosis");
        assert_eq!((first.x, first.y), (0.6985, 1.8034), "{version:?}");
    }
}

/// The boundary itself, stated as the release notes state it rather than
/// as the code spells it.
#[test]
fn the_correction_covers_every_release_before_the_upstream_fix() {
    // 9.99 is the development branch that became 10.0, so it is wholly
    // before the fix; 11.99 became 12.0 and is wholly after. Only 10.99,
    // the branch the fix landed on, is undatable — see the test above.
    for affected in ["8.0.0", "9.0.0", "9.99.0", "10.0.0", "10.0.5", "10.0.6"] {
        assert_eq!(
            classify_erc_coordinates(Some(affected)).status,
            ErcCoordinateStatus::Corrected,
            "{affected}"
        );
    }
    for fixed in [FIRST_FIXED_KICAD, "10.0.8", "10.1.0", "11.0.0", "11.99.0"] {
        assert_eq!(
            classify_erc_coordinates(Some(fixed)).status,
            ErcCoordinateStatus::Verbatim,
            "{fixed}"
        );
    }
}

/// What kicad-cli 10.0.5 writes for a schematic with nothing wrong: the
/// root sheet is always listed and always carries a `violations` array.
#[test]
fn a_clean_report_is_an_empty_list() {
    let clean: serde_json::Value = serde_json::from_str(CLEAN_REPORT).unwrap();
    assert!(parse_erc_json(&clean).unwrap().violations.is_empty());
    let hierarchy = serde_json::json!({
        "$schema": "https://schemas.kicad.org/erc.v1.json",
        "kicad_version": "10.0.5",
        "sheets": [
            { "path": "/", "uuid_path": "/a", "violations": [] },
            { "path": "/ampli_ht_vertical/", "uuid_path": "/a/b", "violations": [] }
        ]
    });
    assert!(parse_erc_json(&hierarchy).unwrap().violations.is_empty());
}

/// Zero violations is what a clean schematic looks like, so a report of
/// any other shape must be an error and must say what was wrong with it
/// (#581). This used to be pinned the other way round.
#[test]
fn reports_of_another_shape_are_refused_not_read_as_clean() {
    for (report, names) in [
        (serde_json::json!({}), "'sheets'"),
        // DRC-shaped input (top-level violations) is not an ERC report.
        (
            serde_json::json!({ "violations": [{ "severity": "error" }] }),
            "top-level keys: violations",
        ),
        (serde_json::json!({ "sheets": "not an array" }), "'sheets'"),
        (serde_json::json!([]), "not an object"),
        (serde_json::json!({ "sheets": [] }), "no sheets"),
        (
            serde_json::json!({ "sheets": [{ "path": "/power/" }] }),
            "sheet '/power/'",
        ),
        (
            serde_json::json!({ "sheets": [
                { "path": "/", "violations": [] },
                { "violations": "not an array" }
            ] }),
            "sheet #1",
        ),
    ] {
        let error =
            parse_erc_json(&report).expect_err("an unrecognised report is not a clean result");
        let message = format!("{error:#}");
        assert!(message.contains(names), "{report}: {message}");
    }
}

/// The same refusal through the real invocation path, with a stand-in
/// kicad-cli that exits 0 and writes a report of the wrong shape.
#[tokio::test]
async fn run_erc_refuses_an_unrecognised_report_and_cleans_up() {
    for (stem, report) in [
        ("erc-empty-object", "{}"),
        ("erc-drc-shaped", r#"{"violations":[]}"#),
    ] {
        let project = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let control = tempfile::tempdir().unwrap();
        let schematic = project.path().join("clock.kicad_sch");
        std::fs::write(&schematic, "(kicad_sch)").unwrap();
        let observed = control.path().join("observed.txt");
        let cli = erc_cli(control.path(), stem, &observed, Some(report), 0);

        let error = run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
            .await
            .expect_err("a report of the wrong shape is not zero violations");
        assert!(format!("{error:#}").contains("'sheets'"), "{error:#}");
        assert_empty(scratch.path());
    }
}

#[tokio::test]
async fn run_erc_missing_report_returns_typed_error_with_diagnostics_and_cleans_up() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let schematic = project.path().join("clock.kicad_sch");
    std::fs::write(
        &schematic,
        include_bytes!("../../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
    )
    .unwrap();
    let cli = test_support::write_script(
        control.path(),
        "erc-missing-report",
        "#!/bin/sh\nprintf 'Found 0 violations\\nSaved ERC Report to %s\\n' \"$4\"\nexit 0\n",
        "@echo off\r\necho Found 0 violations\r\necho Saved ERC Report to %~4\r\nexit /b 0\r\n",
    );

    let error = run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
        .await
        .expect_err("a missing temporary ERC report is not success");
    let missing = error
        .downcast_ref::<CliReportMissingError>()
        .expect("must return CliReportMissingError");
    assert_eq!(missing.check, "ERC");
    assert!(missing.path.starts_with(scratch.path()));
    assert!(
        missing.diagnostics.contains("Found 0 violations"),
        "{}",
        missing.diagnostics
    );
    assert_empty(scratch.path());

    let silent_cli = test_support::write_script(
        control.path(),
        "erc-silent-missing-report",
        "#!/bin/sh\nexit 0\n",
        "@exit /b 0\r\n",
    );
    let error = run_erc_with_temp_root(
        silent_cli.to_str().unwrap(),
        &schematic,
        Some(scratch.path()),
    )
    .await
    .expect_err("a silent missing temporary ERC report is not success");
    let missing = error
        .downcast_ref::<CliReportMissingError>()
        .expect("must return CliReportMissingError");
    assert_eq!(missing.diagnostics, "no diagnostic output");
    assert_empty(scratch.path());
}

#[cfg(unix)]
#[tokio::test]
async fn run_erc_non_utf8_report_is_not_misreported_as_missing() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let control = tempfile::tempdir().unwrap();
    let schematic = project.path().join("clock.kicad_sch");
    std::fs::write(
        &schematic,
        include_bytes!("../../../../copperpour-core/tests/fixtures/single_pin_nets.kicad_sch"),
    )
    .unwrap();
    let cli = test_support::write_script(
        control.path(),
        "erc-bad-utf8",
        "#!/bin/sh\nprintf '\\377' > \"$4\"\nexit 0\n",
        "",
    );

    let error = run_erc_with_temp_root(cli.to_str().unwrap(), &schematic, Some(scratch.path()))
        .await
        .expect_err("invalid UTF-8 report must fail");
    assert!(
        error.downcast_ref::<CliReportMissingError>().is_none(),
        "unreadable report must not be classified as missing: {error:#}"
    );
    let text = format!("{error:#}");
    assert!(
        text.contains("failed to read temporary ERC report"),
        "{text}"
    );
    assert!(!text.contains("not found"), "{text}");
    assert_empty(scratch.path());
}
