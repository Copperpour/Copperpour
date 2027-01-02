use super::*;

const DRU: &str = r#"(version 1)

# Generated: do not edit (a comment with a "(rule" in it)

(rule "mains_8mm"
	(condition "A.NetClass == 'MAINS' && B.NetClass != 'MAINS'")
	(constraint clearance (min 8mm))
	(constraint creepage (min 8mm)))

(rule "only_creepage"
	(condition "A.NetName == '/x(1)'")
	(constraint creepage (min 2mm)))

(rule "fine_pitch"
	(condition "A.memberOfFootprint('U408')")
	(constraint clearance (min 0.125mm)))
"#;

#[test]
fn strips_creepage_and_keeps_rules_well_formed() {
    let out = strip_creepage_constraints(DRU).expect("creepage present");
    assert!(!out.contains("creepage"), "{out}");
    assert!(
        !out.contains("only_creepage"),
        "a rule left without constraint goes: {out}"
    );
    assert!(
        out.contains("\t(constraint clearance (min 8mm)))\n\n\n\n(rule \"fine_pitch\""),
        "the mains rule keeps its closing parenthesis: {out}"
    );
    assert!(out.contains("(constraint clearance (min 0.125mm)))"));
    assert!(out.contains("# Generated: do not edit (a comment with a \"(rule\" in it)"));
    assert!(strip_creepage_constraints(&out).is_none());
}

#[test]
fn nothing_to_strip_and_malformed_files_are_left_alone() {
    assert!(
        strip_creepage_constraints("(version 1)\n(rule a (constraint clearance (min 1mm)))\n")
            .is_none()
    );
    assert!(strip_creepage_constraints("(rule a (constraint creepage (min 1mm))").is_none());
    // `creepage` in a condition string is not a constraint.
    assert!(strip_creepage_constraints(
        "(rule a (condition \"A.NetName == '(constraint creepage'\") (constraint clearance (min 1mm)))"
    )
    .is_none());
}

#[test]
fn unbalanced_parentheses_in_strings_and_comments_do_not_count() {
    // A scan that counted these would end with an open expression, give
    // up, and run the full DRC without saying why.
    let in_string = "(version 1)\n(rule \"a\"\n\t(condition \"A.NetName == '/x('\")\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
    let out = strip_creepage_constraints(in_string).expect("strips despite the string");
    assert!(!out.contains("creepage"), "{out}");
    assert!(out.contains("(condition \"A.NetName == '/x('\")"), "{out}");
    assert!(out.contains("(constraint clearance (min 1mm)))"), "{out}");

    let in_comment = "(version 1)\n# a lone ( here\n(rule \"b\"\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
    let out = strip_creepage_constraints(in_comment).expect("strips despite the comment");
    assert!(!out.contains("creepage"), "{out}");
    assert!(out.contains("# a lone ( here\n"), "{out}");
    assert!(out.contains("(constraint clearance (min 1mm)))"), "{out}");
}

#[test]
fn a_hash_opens_a_comment_only_at_the_start_of_a_line() {
    // KiCad's lexer (common/dsnlexer.cpp) reads `#` as a comment only as
    // a line's first non-blank character. Elsewhere it is text, and
    // skipping the rest of the line would lose the closing parentheses.
    let mid_line = "(version 1)\n(rule \"e\" #tag (constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
    let out = strip_creepage_constraints(mid_line).expect("strips despite the mid-line #");
    assert!(!out.contains("creepage"), "{out}");
    assert!(
        out.contains("(rule \"e\" #tag (constraint clearance (min 1mm))"),
        "{out}"
    );

    let indented = "(version 1)\n(rule \"f\"\n\t# a lone ( here\n\t(constraint clearance (min 1mm))\n\t(constraint creepage (min 2mm)))\n";
    let out = strip_creepage_constraints(indented).expect("an indented # is still a comment");
    assert!(!out.contains("creepage"), "{out}");
    assert!(out.contains("\t# a lone ( here\n"), "{out}");
}

#[test]
fn a_rule_left_with_only_non_constraint_clauses_is_dropped_whole() {
    // A rule without a constraint does nothing, whatever else it says.
    let dru = "(version 1)\n(rule \"c\" (layer outer) (constraint creepage (min 1mm)))\n(rule \"d\" (constraint clearance (min 1mm)))\n";
    let out = strip_creepage_constraints(dru).expect("creepage present");
    assert_eq!(
        out,
        "(version 1)\n\n(rule \"d\" (constraint clearance (min 1mm)))\n"
    );
}

#[cfg(unix)]
#[test]
fn view_links_the_project_and_rewrites_only_the_rules() {
    let dir = tempfile::tempdir().unwrap();
    let pcb = dir.path().join("b.kicad_pcb");
    std::fs::write(&pcb, "(kicad_pcb)").unwrap();
    std::fs::write(dir.path().join("b.kicad_pro"), "{}").unwrap();
    std::fs::write(dir.path().join("b.kicad_sch"), "(kicad_sch)").unwrap();
    std::fs::write(dir.path().join("b.kicad_dru"), DRU).unwrap();
    let (view, board) = creepage_free_view(&pcb).unwrap().expect("view");
    assert_eq!(board, view.path().join("b.kicad_pcb"));
    for name in ["b.kicad_pcb", "b.kicad_pro", "b.kicad_sch"] {
        let link = view.path().join(name);
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "{name}"
        );
    }
    let rules = std::fs::read_to_string(view.path().join("b.kicad_dru")).unwrap();
    assert!(!rules.contains("creepage"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.kicad_dru")).unwrap(),
        DRU
    );
    let view_path = view.path().to_path_buf();
    drop(view);
    assert!(!view_path.exists(), "the view is removed after use");
}

/// #312: a candidate written elsewhere, under another name, is checked
/// by kicad-cli as the source board of the source project, with that
/// project's rules and netclasses beside it; the project is not written.
#[cfg(unix)]
#[tokio::test]
async fn candidate_is_checked_under_the_source_projects_rules() {
    const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project.path().join("b.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb source)").unwrap();
    std::fs::write(project.path().join("b.kicad_pro"), "{\"netclasses\":1}").unwrap();
    std::fs::write(project.path().join("b.kicad_dru"), RULES).unwrap();
    let candidate = elsewhere.path().join("routed.kicad_pcb");
    std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
    let listing = |dir: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let project_before = listing(project.path());
    // Records the board path it was given, that board's contents and the
    // project files beside it, then writes an empty report.
    let cli = test_support::write_script(
        seen.path(),
        "drc-project-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 cp \"$last\" '{seen}/contents'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_pro\" '{seen}/project'\n\
                 echo 'Failed to fetch schematic netlist for parity tests' >&2\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
            seen = seen.path().display()
        ),
        "@exit /b 1\r\n",
    );
    let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
        .await
        .unwrap();
    assert!(!report.creepage_skipped);
    // Parity reads the source project's schematic, so an unchecked
    // parity names that schematic, not one beside the candidate.
    let diagnostic = report.schematic_parity_diagnostic.expect("parity not run");
    assert!(
        diagnostic.contains(&project.path().join("b.kicad_sch").display().to_string()),
        "{diagnostic}"
    );
    let read = |name: &str| std::fs::read_to_string(seen.path().join(name)).unwrap();
    let checked = PathBuf::from(read("board"));
    assert_eq!(checked.file_name(), board.file_name());
    let view = checked.parent().unwrap();
    assert!(
        view.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("copperpour-drc-"),
        "kicad-cli must check the board inside the view: {}",
        checked.display()
    );
    assert!(!view.exists(), "the view is removed after the DRC");
    assert_eq!(read("contents"), "(kicad_pcb candidate)");
    assert_eq!(read("rules"), RULES);
    assert_eq!(read("project"), "{\"netclasses\":1}");
    assert_eq!(listing(project.path()), project_before);
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        "(kicad_pcb source)",
        "the source board is never written"
    );
    assert_eq!(
        listing(elsewhere.path()),
        vec![std::ffi::OsString::from("routed.kicad_pcb")],
        "no report is left beside the candidate"
    );
}

/// `skip_creepage` on a candidate: the view's rules are the source
/// project's without the creepage constraints, every other rule kept, and
/// the report says so; without creepage in the project, nothing is left
/// out and the report does not claim it. The project is never written.
#[cfg(unix)]
#[tokio::test]
async fn candidate_skips_only_the_source_projects_creepage() {
    const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n";
    const NO_CREEPAGE: &str =
        "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project.path().join("b.kicad_pcb");
    let dru = project.path().join("b.kicad_dru");
    std::fs::write(&board, "(kicad_pcb source)").unwrap();
    std::fs::write(&dru, RULES).unwrap();
    let candidate = elsewhere.path().join("routed.kicad_pcb");
    std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();
    // Records the rules beside the board it was given, then writes an
    // empty report.
    let cli = test_support::write_script(
        seen.path(),
        "drc-creepage-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
            seen = seen.path().display()
        ),
        "@exit /b 1\r\n",
    );
    let cli = cli.to_str().unwrap();
    let rules_seen = || std::fs::read_to_string(seen.path().join("rules")).unwrap();

    let report = run_drc_as_project(cli, &candidate, &board, true)
        .await
        .unwrap();
    assert!(report.creepage_skipped);
    let checked = rules_seen();
    assert_eq!(checked, strip_creepage_constraints(RULES).unwrap());
    assert!(
        checked.contains("(constraint clearance (min 40mm))"),
        "{checked}"
    );
    assert!(!checked.contains("creepage"), "{checked}");
    assert_eq!(std::fs::read_to_string(&dru).unwrap(), RULES);

    let report = run_drc_as_project(cli, &candidate, &board, false)
        .await
        .unwrap();
    assert!(!report.creepage_skipped);
    assert_eq!(
        rules_seen(),
        RULES,
        "without skip_creepage every rule applies"
    );

    std::fs::write(&dru, NO_CREEPAGE).unwrap();
    let report = run_drc_as_project(cli, &candidate, &board, true)
        .await
        .unwrap();
    assert!(
        !report.creepage_skipped,
        "nothing was left out, so the report must not say so"
    );
    assert_eq!(rules_seen(), NO_CREEPAGE);
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        "(kicad_pcb source)",
        "the source board is never written"
    );
}

#[test]
fn no_view_without_creepage() {
    let dir = tempfile::tempdir().unwrap();
    let pcb = dir.path().join("b.kicad_pcb");
    std::fs::write(&pcb, "(kicad_pcb)").unwrap();
    assert!(creepage_free_view(&pcb).unwrap().is_none());
    std::fs::write(dir.path().join("b.kicad_dru"), "(version 1)\n").unwrap();
    assert!(creepage_free_view(&pcb).unwrap().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn drc_report_never_touches_the_project_directory() {
    let project = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project.path().join("b.kicad_pcb");
    let existing_report = board.with_extension("drc.json");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    std::fs::write(&existing_report, b"OLD-REPORT").unwrap();

    let observed = seen.path().join("observed.txt");
    let cli = test_support::write_script(
        seen.path(),
        "drc-output-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\n\
                 printf '%s' \"$out\" > '{observed}'\n\
                 printf '%s' '{{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}}' > \"$out\"\nexit 0\n",
            observed = observed.display()
        ),
        "@exit /b 1\r\n",
    );

    let original_permissions = {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(project.path()).unwrap().permissions();
        let mut read_only = original.clone();
        read_only.set_mode(0o555);
        std::fs::set_permissions(project.path(), read_only).unwrap();
        original
    };

    let result = run_drc(cli.to_str().unwrap(), &board, false).await;

    std::fs::set_permissions(project.path(), original_permissions).unwrap();

    assert!(result.unwrap().violations.is_empty());
    assert_eq!(std::fs::read(&existing_report).unwrap(), b"OLD-REPORT");
    let report_path = PathBuf::from(std::fs::read_to_string(observed).unwrap().trim());
    assert_ne!(report_path.parent(), Some(project.path()));
    assert!(!report_path.exists(), "temporary report should be removed");
}

#[cfg(unix)]
#[tokio::test]
async fn project_view_drc_never_overwrites_existing_project_drc_json() {
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project.path().join("b.kicad_pcb");
    let dru = project.path().join("b.kicad_dru");
    let existing_report = board.with_extension("drc.json");
    std::fs::write(&board, "(kicad_pcb source)").unwrap();
    std::fs::write(
        &dru,
        "(version 1)\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n",
    )
    .unwrap();
    std::fs::write(&existing_report, b"OLD-REPORT").unwrap();

    let candidate = elsewhere.path().join("routed.kicad_pcb");
    std::fs::write(&candidate, "(kicad_pcb candidate)").unwrap();

    let cli = test_support::write_script(
        seen.path(),
        "drc-view-probe",
        "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; done\n\
             printf '%s' '{\"violations\":[],\"unconnected_items\":[],\"schematic_parity\":[]}' > \"$out\"\nexit 0\n",
        "@exit /b 1\r\n",
    );

    let report = run_drc_as_project(cli.to_str().unwrap(), &candidate, &board, false)
        .await
        .unwrap();
    assert!(report.violations.is_empty());
    assert_eq!(
        std::fs::read(&existing_report).unwrap(),
        b"OLD-REPORT",
        "run_drc_as_project must not overwrite project <board>.drc.json"
    );

    let report = run_drc_with(cli.to_str().unwrap(), &board, false, true, false)
        .await
        .unwrap();
    assert!(report.creepage_skipped);
    assert_eq!(
        std::fs::read(&existing_report).unwrap(),
        b"OLD-REPORT",
        "skip_creepage view must not overwrite project <board>.drc.json"
    );
}
