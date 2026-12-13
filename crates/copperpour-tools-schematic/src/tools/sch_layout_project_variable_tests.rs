use super::*;

const PROJECT: &str = "layout_properties_kicad10/base/sparse.kicad_pro";

fn snapshot(revision: &str) -> Sheet {
    let mut sheet = Sheet::input(&format!(
        "layout_project_variables_kicad10/{revision}/sparse.kicad_sch"
    ));
    // macOS can put temporary files below the /var symlink.
    sheet.path = sheet.path.canonicalize().unwrap();
    fs::copy(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures")
            .join(PROJECT),
        sheet.path.with_extension("kicad_pro"),
    )
    .unwrap();
    sheet
}

fn sibling(current: &Sheet, previous: &Sheet) -> PathBuf {
    let backup = current.path.with_file_name("sparse-before.kicad_sch");
    fs::copy(&previous.path, &backup).unwrap();
    backup
}

async fn compare_backup(handler: &McpHandler, current: &Sheet, backup: &Path) -> Value {
    let files = current.files();
    let args = json!({"baseline": backup});
    let result = ok(handler, current, TOOL, args.clone()).await;
    assert_eq!(ok(handler, current, TOOL, args).await, result);
    assert_eq!(current.files(), files);
    result
}

fn assert_unproved_datasheet(result: &Value, sheet: &Sheet) {
    assert_verdict(result, "blocked");
    assert_eq!(
        result["reasons"],
        json!([format!(
            "symbol {} (R1) cannot establish unchanged field \"Datasheet\": an unresolved expression has changed saved inputs",
            symbol_uuid(sheet, "R1"),
        )]),
        "{result}"
    );
}

#[test]
fn a_renamed_backup_must_keep_its_sheet_uuid_and_instance_records() {
    let current = snapshot("candidate");
    let previous = snapshot("baseline");
    let backup = sibling(&current, &previous);
    let current_source = fs::read_to_string(&current.path).unwrap();
    let current_tree = current.tree();
    let previous_source = fs::read_to_string(backup.as_path()).unwrap();
    let proof = |source: &str| {
        let tree = copperpour_sexp::parse_sexp(source).unwrap();
        super::super::properties::same_project_variables(
            (&backup, source, &tree),
            (&current.path, &current_source, &current_tree),
        )
    };
    assert!(proof(&previous_source));
    // Change the parsed proof input only. The saved fixtures remain intact.
    let uuid = current_tree.find_str("uuid").unwrap();
    let original = format!(r#"(uuid "{uuid}")"#);
    let replacement = r#"(uuid "a8a26677-7677-4a4e-8264-b01e27fe65ae")"#;
    assert!(!proof(&previous_source.replacen(&original, replacement, 1)));
    assert!(!proof(&previous_source.replacen(
        r#"(project "sparse""#,
        r#"(project "another-project""#,
        1,
    )));
}

#[tokio::test]
async fn an_owned_sheet_can_use_a_renamed_backup_beside_it() {
    let current = snapshot("candidate");
    let backup = sibling(&current, &snapshot("baseline"));
    let result = compare_backup(&handler().await, &current, &backup).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]));
}

#[tokio::test]
async fn an_owned_backup_preserves_the_drawing_only_shortcut() {
    let handler = handler().await;
    let current = snapshot("candidate");
    ok(
        &handler,
        &current,
        "edit_schematic_component",
        json!({"reference":"R2","fields":{"BOM Comments":"${UNRESOLVED}"}}),
    )
    .await;
    let backup = sibling(&current, &current);
    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]));
    ok(
        &handler,
        &current,
        "add_schematic_text",
        json!({"text":"Drawing annotation","x":80.0,"y":80.0}),
    )
    .await;
    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]));
}

#[tokio::test]
async fn identical_text_in_another_project_is_not_proven() {
    let current = snapshot("candidate");
    let handler = handler().await;
    // Also exercise the equal-tree shortcut with a copy at another root.
    for revision in ["baseline", "candidate"] {
        let before = snapshot(revision);
        let result = compare(&handler, &before, &current, &[]).await;
        assert_unproved_datasheet(&result, &current);
    }
}

#[tokio::test]
async fn overrides_require_the_same_proven_variable_context() {
    let handler = handler().await;
    let current = snapshot("candidate");
    let other = snapshot("baseline");
    let backup = sibling(&current, &other);
    let fixtures = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures/layout_project_variables_kicad10");
    let copy_project = |variant: &str, destination: PathBuf| {
        fs::copy(fixtures.join(variant).join("sparse.kicad_pro"), destination).unwrap();
    };
    // The sidecar lists a separate root and owns neither compared sheet.
    let project = other.path.with_extension("kicad_pro");
    copy_project("override-b", project.clone());
    let args = json!({"project": project, "new_name": "unrelated"});
    let (error, result) = rpc(&handler, "rename_project", args).await;
    assert!(!error, "{result}");
    let root = "unrelated.kicad_sch";
    fs::copy(
        other.path.with_file_name(root),
        current.path.with_file_name(root),
    )
    .unwrap();
    fs::copy(
        other.path.with_file_name("unrelated.kicad_pro"),
        backup.with_extension("kicad_pro"),
    )
    .unwrap();

    let owner = current.path.with_extension("kicad_pro");
    assert_unproved_datasheet(&compare_backup(&handler, &current, &backup).await, &current);
    copy_project("override-a", owner.clone());
    assert_unproved_datasheet(&compare_backup(&handler, &current, &backup).await, &current);
    copy_project("override-b", owner);
    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]));
}

#[tokio::test]
async fn an_unlinked_copy_elsewhere_in_the_project_is_not_a_sibling_backup() {
    let current = snapshot("candidate");
    let other = current.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let backup = other.join("sparse-before.kicad_sch");
    fs::copy(&snapshot("baseline").path, &backup).unwrap();
    let result = ok(
        &handler().await,
        &current,
        TOOL,
        json!({"baseline": backup}),
    )
    .await;
    assert_unproved_datasheet(&result, &current);
}

#[tokio::test]
async fn a_backup_requires_a_structurally_owned_current_sheet() {
    let current = snapshot("candidate");
    fs::remove_file(current.path.with_extension("kicad_pro")).unwrap();
    let backup = sibling(&current, &snapshot("baseline"));
    let result = compare_backup(&handler().await, &current, &backup).await;
    assert_unproved_datasheet(&result, &current);
}

#[tokio::test]
async fn a_changed_project_relative_suffix_is_not_layout() {
    let handler = handler().await;
    let current = snapshot("candidate");
    let backup = sibling(&current, &snapshot("baseline"));
    ok(
        &handler,
        &current,
        "edit_schematic_component",
        json!({"reference":"R1","datasheet":"${KIPRJMOD}/replacement.pdf"}),
    )
    .await;
    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "blocked");
    assert_eq!(
        result["reasons"],
        json!([format!(
            "symbol {} (R1) changed field \"Datasheet\"",
            symbol_uuid(&current, "R1")
        )])
    );
}

#[tokio::test]
async fn the_project_proof_does_not_cover_other_substitutions() {
    let handler = handler().await;
    for (target, field, value) in [
        ("R1", "Datasheet", "${KIPRJMOD}/${UNRESOLVED}.pdf"),
        ("R2", "BOM Comments", "${UNRESOLVED}"),
    ] {
        let current = snapshot("candidate");
        let previous = snapshot("baseline");
        for sheet in [&current, &previous] {
            let args = if field == "Datasheet" {
                json!({"reference":target,"datasheet":value})
            } else {
                json!({"reference":target,"fields":{(field):value}})
            };
            ok(&handler, sheet, "edit_schematic_component", args).await;
        }
        let backup = sibling(&current, &previous);
        let result = compare_backup(&handler, &current, &backup).await;
        assert_verdict(&result, "blocked");
        assert_eq!(
            result["reasons"],
            json!([format!(
                "symbol {} ({target}) cannot establish unchanged field {field:?}: an unresolved expression has changed saved inputs",
                symbol_uuid(&current, target)
            )]),
            "{result}"
        );
    }
}

#[tokio::test]
async fn a_symbol_field_can_shadow_the_project_variable() {
    let handler = handler().await;
    let current = snapshot("candidate");
    let previous = snapshot("baseline");
    for sheet in [&current, &previous] {
        ok(
            &handler,
            sheet,
            "edit_schematic_component",
            json!({"reference":"R1","fields":{"KIPRJMOD":"${UNRESOLVED}"}}),
        )
        .await;
    }
    let backup = sibling(&current, &previous);
    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "blocked");
    let datasheet = json!(format!(
        "symbol {} (R1) cannot establish unchanged field \"Datasheet\": an unresolved expression has changed saved inputs",
        symbol_uuid(&current, "R1"),
    ));
    assert!(
        result["reasons"].as_array().unwrap().contains(&datasheet),
        "{result}"
    );
}

#[tokio::test]
async fn a_parent_sheet_field_can_shadow_the_project_variable() {
    let handler = handler().await;
    let fixtures = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures/layout_project_variables_kicad10/parent-shadow");
    let mut current = Sheet::copy(&fixtures.join("child.kicad_sch"));
    current.path = current.path.canonicalize().unwrap();
    let root = current.path.with_file_name("sparse.kicad_sch");
    fs::copy(fixtures.join("plain.kicad_sch"), &root).unwrap();
    fs::copy(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
            .join("tests/fixtures/region_cleanup_kicad10/sparse/sparse.kicad_pro"),
        root.with_extension("kicad_pro"),
    )
    .unwrap();
    let backup = sibling(&current, &current);
    ok(
        &handler,
        &current,
        "edit_schematic_component",
        json!({"reference":"R2","field_placements":{"Reference":{"x":40.64}}}),
    )
    .await;

    let result = compare_backup(&handler, &current, &backup).await;
    assert_verdict(&result, "unchanged");
    assert_eq!(result["reasons"], json!([]));

    fs::copy(fixtures.join("shadow.kicad_sch"), &root).unwrap();
    assert_unproved_datasheet(&compare_backup(&handler, &current, &backup).await, &current);
}

#[tokio::test]
async fn a_title_alias_cannot_hide_the_project_dependency() {
    let handler = handler().await;
    let current = snapshot("candidate");
    ok(
        &handler,
        &current,
        "set_schematic_title_block",
        json!({"comment_1":"${KIPRJMOD}/fixture.pdf"}),
    )
    .await;
    ok(
        &handler,
        &current,
        "edit_schematic_component",
        json!({"reference":"R1","datasheet":"${COMMENT1}"}),
    )
    .await;
    let before = current.fork();
    let result = compare(&handler, &before, &current, &[]).await;
    assert_unproved_datasheet(&result, &current);
    ok(
        &handler,
        &current,
        "add_schematic_text",
        json!({"text":"Drawing annotation","x":80.0,"y":80.0}),
    )
    .await;
    let result = compare(&handler, &before, &current, &[]).await;
    assert_unproved_datasheet(&result, &current);
}

#[cfg(unix)]
#[tokio::test]
async fn an_aliased_parent_cannot_hide_a_competing_project() {
    let current = snapshot("candidate");
    let backup = sibling(&current, &snapshot("baseline"));
    let other = tempfile::tempdir().unwrap();
    let alias = other.path().join("linked");
    std::os::unix::fs::symlink(current.dir.path(), &alias).unwrap();
    let handler = handler().await;
    for path in [&backup, &current.path] {
        let result = ok(
            &handler,
            &current,
            TOOL,
            json!({"baseline":alias.join(path.file_name().unwrap())}),
        )
        .await;
        assert_unproved_datasheet(&result, &current);
    }
    let unchanged = compare(&handler, &current, &current, &[]).await;
    assert_verdict(&unchanged, "unchanged");
    assert_eq!(unchanged["reasons"], json!([]));
}

#[tokio::test]
async fn project_only_comparisons_cannot_prove_netclass_from_sheet_data() {
    let handler = handler().await;
    let current = snapshot("candidate");
    ok(
        &handler,
        &current,
        "set_schematic_title_block",
        json!({"comment_1":"${KIPRJMOD}"}),
    )
    .await;
    ok(
        &handler,
        &current,
        "edit_schematic_component",
        json!({"reference":"R1","datasheet":"${NET_CLASS(1)}"}),
    )
    .await;
    let before = current.fork();
    let result = compare(&handler, &before, &current, &[]).await;
    assert_unproved_datasheet(&result, &current);
}
