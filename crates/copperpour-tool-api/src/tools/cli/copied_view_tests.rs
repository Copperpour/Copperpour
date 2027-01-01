use super::*;

const ROOT: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
);
const BANK: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"
);
const CELL: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"
);
const PROJECT: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
);
const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";

/// The project in `dir` with the root placing its bank sheet as
/// `sheetfile`, the bank written at `bank_at` and its cell sheet beside it;
/// returns the board.
fn project(dir: &Path, sheetfile: &str, bank_at: &Path) -> PathBuf {
    let board = dir.join("nested_pages.kicad_pcb");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&board, "(kicad_pcb source)").unwrap();
    std::fs::write(board.with_extension("kicad_pro"), PROJECT).unwrap();
    std::fs::write(board.with_extension("kicad_dru"), RULES).unwrap();
    let root = ROOT.replace(
        "(property \"Sheetfile\" \"bank.kicad_sch\"",
        &format!("(property \"Sheetfile\" \"{sheetfile}\""),
    );
    std::fs::write(board.with_extension("kicad_sch"), root).unwrap();
    std::fs::create_dir_all(bank_at.parent().unwrap()).unwrap();
    std::fs::write(bank_at, BANK).unwrap();
    std::fs::write(bank_at.with_file_name("cell.kicad_sch"), CELL).unwrap();
    board
}

fn candidate(dir: &Path) -> PathBuf {
    let candidate = dir.join("routed.kicad_pcb");
    std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
    candidate
}

/// Copies the directory of the board it is given to `seen/view` and its
/// arguments to `seen/args`, one a line, then writes an empty report, as
/// KiCad does whether or not parity ran.
#[cfg(unix)]
fn recording_cli(seen: &Path) -> PathBuf {
    test_support::write_script(
        seen,
        "drc-copy-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 rm -rf '{seen}/view'; cp -R \"$(dirname \"$last\")\" '{seen}/view'\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 printf '%s\\n' \"$@\" > '{seen}/args'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
            seen = seen.display()
        ),
        "@exit /b 1\r\n",
    )
}

/// The arguments `recording_cli` was last given.
#[cfg(unix)]
fn recorded_args(seen: &Path) -> Vec<String> {
    std::fs::read_to_string(seen.join("args"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Without parity, the copied view holds no schematic, the zones are
/// refilled when asked, and the empty parity array KiCad writes is
/// reported as not run, not as a checked zero (#516).
#[cfg(unix)]
#[tokio::test]
async fn a_copied_view_without_parity_holds_no_schematic_and_reports_parity_not_run() {
    let project_dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project(
        project_dir.path(),
        "sub/bank.kicad_sch",
        &project_dir.path().join("sub/bank.kicad_sch"),
    );
    let before = files(project_dir.path());
    let candidate = candidate(elsewhere.path());
    let cli = recording_cli(seen.path());

    let report = run_drc_in_copied_view(
        cli.to_str().unwrap(),
        &candidate,
        &board,
        None,
        true,
        ExcludedFindings::Omit,
        false,
    )
    .await
    .unwrap();

    assert!(report.schematic_parity.is_none());
    assert!(
        report
            .schematic_parity_diagnostic
            .as_deref()
            .is_some_and(|reason| reason.contains("not asked")),
        "{:?}",
        report.schematic_parity_diagnostic
    );
    let view = files(&seen.path().join("view"));
    assert!(
        view.keys()
            .all(|name| name.extension().is_none_or(|ext| ext != "kicad_sch")),
        "{:?}",
        view.keys().collect::<Vec<_>>()
    );
    let args = recorded_args(seen.path());
    assert!(args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
    assert!(
        !args.iter().any(|arg| arg == "--schematic-parity"),
        "{args:?}"
    );
    assert_eq!(files(project_dir.path()), before);
}

/// The symbolic-link view takes the same two switches.
#[cfg(unix)]
#[tokio::test]
async fn a_project_view_refills_and_leaves_parity_out_when_asked() {
    let project_dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project(
        project_dir.path(),
        "sub/bank.kicad_sch",
        &project_dir.path().join("sub/bank.kicad_sch"),
    );
    let candidate = candidate(elsewhere.path());
    let cli = recording_cli(seen.path());
    let cli = cli.to_str().unwrap();

    let report = run_drc_as_project_with(
        cli,
        &candidate,
        &board,
        false,
        true,
        ExcludedFindings::Include,
        false,
    )
    .await
    .unwrap();
    assert!(report.schematic_parity.is_none());
    let args = recorded_args(seen.path());
    assert!(args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
    assert!(args.iter().any(|arg| arg == "--severity-all"), "{args:?}");
    assert!(
        !args.iter().any(|arg| arg == "--schematic-parity"),
        "{args:?}"
    );

    run_drc_as_project(cli, &candidate, &board, false)
        .await
        .unwrap();
    let args = recorded_args(seen.path());
    assert!(!args.iter().any(|arg| arg == "--refill-zones"), "{args:?}");
    assert!(
        args.iter().any(|arg| arg == "--schematic-parity"),
        "{args:?}"
    );
}

/// Every file under `dir` with its bytes, by path relative to `dir`.
#[cfg(unix)]
fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path.strip_prefix(dir).unwrap().to_path_buf(), bytes);
            }
        }
    }
    found
}

/// The candidate under the board's name, the project's files, the root
/// and every sheet where KiCad looks for it (the cell from the bank's
/// directory): parity runs, the rules are the project's or the given ones,
/// and the project is not written.
#[cfg(unix)]
#[tokio::test]
async fn copies_the_project_and_its_whole_hierarchy() {
    let project_dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project(
        project_dir.path(),
        "sub/bank.kicad_sch",
        &project_dir.path().join("sub/bank.kicad_sch"),
    );
    let before = files(project_dir.path());
    let candidate = candidate(elsewhere.path());
    let cli = recording_cli(seen.path());
    let cli = cli.to_str().unwrap();

    let report = run_drc_in_copied_view(
        cli,
        &candidate,
        &board,
        None,
        false,
        ExcludedFindings::Omit,
        true,
    )
    .await
    .unwrap();

    assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
    assert_eq!(report.schematic_parity_diagnostic, None);
    let mut expected = before.clone();
    expected.insert(
        "nested_pages.kicad_pcb".into(),
        b"(kicad_pcb candidate)".to_vec(),
    );
    assert_eq!(files(&seen.path().join("view")), expected);
    let checked = PathBuf::from(std::fs::read_to_string(seen.path().join("board")).unwrap());
    assert!(!checked.parent().unwrap().exists(), "the copy is removed");
    assert_eq!(files(project_dir.path()), before);

    run_drc_in_copied_view(
        cli,
        &candidate,
        &board,
        Some("(version 1)\n"),
        false,
        ExcludedFindings::Omit,
        true,
    )
    .await
    .unwrap();
    let view = files(&seen.path().join("view"));
    assert_eq!(view[Path::new("nested_pages.kicad_dru")], b"(version 1)\n");
    assert_eq!(files(project_dir.path()), before);
}

/// Each sheet is copied where KiCad looks for it from the copied root, or
/// read in place when named by an absolute path. A sheet that is missing,
/// unreadable or outside the project leaves the schematic out: parity is
/// not run, never a zero, and the reason is given.
#[cfg(unix)]
#[tokio::test]
async fn sheets_are_copied_where_kicad_looks_or_parity_is_not_run() {
    let outer = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let project_dir = outer.path().join("project");
    let outside = outer.path().join("bank.kicad_sch");
    let inside = project_dir.join("bank.kicad_sch");
    let in_sub = project_dir.join("sub/bank.kicad_sch");
    let candidate = candidate(elsewhere.path());
    let cli = recording_cli(seen.path());
    let in_sub_display = in_sub.display().to_string();
    let always = [
        "nested_pages.kicad_pcb",
        "nested_pages.kicad_pro",
        "nested_pages.kicad_dru",
        "nested_pages.kicad_sch",
    ];
    for (sheetfile, bank_at, bank, copies, reason) in [
        (
            "sub/../bank.kicad_sch",
            &inside,
            BANK,
            &["bank.kicad_sch", "cell.kicad_sch"][..],
            None,
        ),
        (outside.to_str().unwrap(), &outside, BANK, &[][..], None),
        (
            "sub/bank.kicad_sch",
            &outside,
            BANK,
            &[][..],
            Some("does not exist"),
        ),
        (
            "../bank.kicad_sch",
            &outside,
            BANK,
            &[][..],
            Some("is outside the project directory"),
        ),
        (
            "sub/bank.kicad_sch",
            &in_sub,
            "(kicad_sch",
            &[][..],
            Some(in_sub_display.as_str()),
        ),
        (
            "sub/bank.kicad_sch",
            &in_sub,
            "(kicad_pcb source)",
            &[][..],
            Some("is not a KiCad schematic"),
        ),
    ] {
        let _ = std::fs::remove_dir_all(&project_dir);
        let _ = std::fs::remove_file(&outside);
        let board = project(&project_dir, sheetfile, bank_at);
        std::fs::write(bank_at, bank).unwrap();
        // A `..` step is resolved on disk, as from a sheet that lives in it.
        std::fs::create_dir_all(project_dir.join("sub")).unwrap();

        let report = run_drc_in_copied_view(
            cli.to_str().unwrap(),
            &candidate,
            &board,
            None,
            false,
            ExcludedFindings::Omit,
            true,
        )
        .await
        .unwrap();

        let diagnostic = report.schematic_parity_diagnostic.unwrap_or_default();
        let names: Vec<PathBuf> = files(&seen.path().join("view")).into_keys().collect();
        match reason {
            None => {
                let parity = report.schematic_parity.as_ref().map(Vec::len);
                assert_eq!(parity, Some(0), "{sheetfile}: {diagnostic}");
                let mut expected: Vec<PathBuf> =
                    always.iter().chain(copies).map(PathBuf::from).collect();
                expected.sort();
                assert_eq!(names, expected, "{sheetfile}");
            }
            Some(reason) => {
                assert!(report.schematic_parity.is_none(), "{sheetfile}");
                assert!(
                    diagnostic.contains("could not be copied") && diagnostic.contains(reason),
                    "{sheetfile}: {diagnostic}"
                );
                assert!(
                    !names.contains(&PathBuf::from("nested_pages.kicad_sch")),
                    "{sheetfile}: the root is left out"
                );
            }
        }
    }
}

/// Without a root schematic or project files, the candidate is still
/// checked. A root saved during the DRC was absent from the checked view.
#[cfg(unix)]
#[tokio::test]
async fn a_board_without_a_schematic_reports_the_missing_root() {
    let project_dir = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project_dir.path().join("b.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb source)").unwrap();
    let candidate = candidate(seen.path());
    let record = recording_cli(seen.path());
    let root = board.with_extension("kicad_sch");
    let cli = test_support::write_script(
        seen.path(),
        "drc-with-late-root",
        &format!(
            "#!/bin/sh\ncp '{fixture}' '{root}' || exit 4\nexec '{record}' \"$@\"\n",
            fixture = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
            ),
            root = root.display(),
            record = record.display(),
        ),
        "@exit /b 1\r\n",
    );

    let report = run_drc_in_copied_view(
        cli.to_str().unwrap(),
        &candidate,
        &board,
        None,
        false,
        ExcludedFindings::Omit,
        true,
    )
    .await
    .unwrap();

    assert!(root.is_file());
    assert!(report.schematic_parity.is_none());
    let diagnostic = report.schematic_parity_diagnostic.unwrap();
    assert!(
        diagnostic.contains(&root.display().to_string()) && diagnostic.contains("does not exist"),
        "{diagnostic}"
    );
    let view: Vec<PathBuf> = files(&seen.path().join("view")).into_keys().collect();
    assert_eq!(view, vec![PathBuf::from("b.kicad_pcb")]);
}

/// The copy is removed when kicad-cli fails too.
#[cfg(unix)]
#[tokio::test]
async fn the_copy_is_removed_when_kicad_cli_fails() {
    let project_dir = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project(
        project_dir.path(),
        "bank.kicad_sch",
        &project_dir.path().join("bank.kicad_sch"),
    );
    let candidate = candidate(seen.path());
    let cli = test_support::write_script(
        seen.path(),
        "drc-fails",
        &format!(
            "#!/bin/sh\nfor a; do last=\"$a\"; done\nprintf '%s' \"$last\" > '{seen}/board'\nexit 3\n",
            seen = seen.path().display()
        ),
        "@exit /b 1\r\n",
    );

    let error = run_drc_in_copied_view(
        cli.to_str().unwrap(),
        &candidate,
        &board,
        None,
        false,
        ExcludedFindings::Omit,
        true,
    )
    .await
    .unwrap_err();

    assert!(format!("{error:#}").contains("exited with 3"), "{error:#}");
    let checked = PathBuf::from(std::fs::read_to_string(seen.path().join("board")).unwrap());
    assert!(
        checked.ends_with("nested_pages.kicad_pcb"),
        "{}",
        checked.display()
    );
    assert!(!checked.parent().unwrap().exists(), "the copy is removed");
}

/// On every platform, a candidate elsewhere under another name is checked
/// under the board's name with the project's files and its whole
/// hierarchy, sheets in a subdirectory included. Before #1387, Windows
/// checked it alone.
#[tokio::test]
async fn a_candidate_is_checked_with_the_projects_rules_and_hierarchy() {
    let project_dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project(
        project_dir.path(),
        "sub/bank.kicad_sch",
        &project_dir.path().join("sub/bank.kicad_sch"),
    );
    // `apply_specctra_ses` passes the canonical board path, which is a
    // verbatim `\\?\` path on Windows.
    let board = board.canonicalize().unwrap();
    let candidate = candidate(elsewhere.path());
    // Records the board, project and rules files named like the board it
    // is given, and reports a parity finding unless the root and both
    // sheets are where KiCad looks for them.
    let finding = r#"[{"type":"missing_footprint","description":"sheet not loaded","severity":"warning","items":[]}]"#;
    let cli = test_support::write_script(
        seen.path(),
        "drc-hierarchy-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 dir=$(dirname \"$last\"); stem=\"${{last%.kicad_pcb}}\"\n\
                 cp \"$last\" '{seen}/board'; cp \"$stem.kicad_pro\" '{seen}/project'; cp \"$stem.kicad_dru\" '{seen}/rules'\n\
                 parity='{finding}'\n\
                 [ -f \"$stem.kicad_sch\" ] && [ -f \"$dir/sub/bank.kicad_sch\" ] && [ -f \"$dir/sub/cell.kicad_sch\" ] && parity='[]'\n\
                 printf '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":%s}}' \"$parity\" > \"$out\"\nexit 0\n",
            seen = seen.path().display()
        ),
        &format!(
            "@echo off\r\n:loop\r\nif \"%~1\"==\"\" goto run\r\nif \"%~1\"==\"--output\" set \"out=%~2\"\r\n\
                 set \"board=%~1\"\r\nshift\r\ngoto loop\r\n:run\r\n\
                 for %%F in (\"%board%\") do set \"dir=%%~dpF\"\r\n\
                 for %%F in (\"%board%\") do set \"stem=%%~dpnF\"\r\n\
                 copy /Y \"%board%\" \"{seen}\\board\" >nul || exit /b 4\r\n\
                 copy /Y \"%stem%.kicad_pro\" \"{seen}\\project\" >nul || exit /b 4\r\n\
                 copy /Y \"%stem%.kicad_dru\" \"{seen}\\rules\" >nul || exit /b 4\r\n\
                 if not exist \"%stem%.kicad_sch\" goto unchecked\r\n\
                 if not exist \"%dir%sub\\bank.kicad_sch\" goto unchecked\r\n\
                 if not exist \"%dir%sub\\cell.kicad_sch\" goto unchecked\r\n\
                 echo {{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}> \"%out%\"\r\nexit /b 0\r\n\
                 :unchecked\r\n\
                 echo {{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":{finding}}}> \"%out%\"\r\nexit /b 0\r\n",
            seen = seen.path().display()
        ),
    );

    let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
        .await
        .unwrap();

    assert_eq!(report.schematic_parity.as_ref().map(Vec::len), Some(0));
    assert_eq!(report.schematic_parity_diagnostic, None);
    let read = |name: &str| std::fs::read_to_string(seen.path().join(name)).unwrap();
    assert_eq!(read("board"), "(kicad_pcb candidate)");
    assert_eq!(read("project"), PROJECT);
    assert_eq!(read("rules"), RULES);
}
