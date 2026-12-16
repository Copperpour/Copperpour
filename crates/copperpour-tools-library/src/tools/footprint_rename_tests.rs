use super::*;

// KiCad 10.0.8 wrote each of these from the stock Hirose FH12-24S; provenance
// in tests/fixtures/rename_footprint_kicad10.README.md.
const SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_footprint_source_kicad10.kicad_mod"
);
const RENAMED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_footprint_renamed_kicad10.kicad_mod"
);
const KEPT_SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_footprint_kept_source_kicad10.kicad_mod"
);
const KEPT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rename_footprint_kept_kicad10.kicad_mod");
const OLD: &str = "Hirose_FH12-24S-0.5SH_1x24-1MP_P0.50mm_Horizontal";
const NEW: &str = "FFC_Hirose_FH12-24S_Renamed";

const OTHER: &str = "(footprint \"Other\"\n\t(version 20260206)\n\t(layer \"F.Cu\")\n)\n";

use copperpour_tool_api::test_support::test_ctx;

/// A library holding `files` (name without extension, content).
fn library(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("Connectors.pretty");
    std::fs::create_dir(&library).unwrap();
    for (name, content) in files {
        std::fs::write(library.join(format!("{name}.kicad_mod")), content).unwrap();
    }
    (dir, library)
}

/// The library's files, sorted by name.
fn files(library: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = std::fs::read_dir(library)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

async fn rename(library: &Path, old: &str, new: &str) -> (bool, serde_json::Value) {
    let result = handle_rename_footprint(
        &json!({ "library_path": library, "footprint_name": old, "new_name": new }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    (result.is_error, serde_json::from_str(&text).unwrap())
}

fn without_uuids(text: &str) -> String {
    regex::Regex::new(r#"\(uuid "[^"]*"\)"#)
        .unwrap()
        .replace_all(text, "(uuid)")
        .into_owned()
}

#[tokio::test]
async fn a_footprint_is_renamed_as_kicad_renames_it() {
    let (_dir, library) = library(&[(OLD, SOURCE), ("Other", OTHER)]);
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(!is_error, "{body}");

    let files = files(&library);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [format!("{NEW}.kicad_mod").as_str(), "Other.kicad_mod"]
    );
    assert_eq!(
        without_uuids(&files[0].1),
        without_uuids(RENAMED),
        "the name and the Value change as KiCad changes them, and nothing else"
    );
    assert_eq!(files[1].1, OTHER);
    assert_eq!(body["previous_name"], OLD);
    assert_eq!(body["name"], NEW);
    assert_eq!(body["value"], json!({ "previous": OLD, "current": NEW }));
    assert!(
        body["kept_references"]
            .as_str()
            .unwrap()
            .contains("set_symbol_properties"),
        "{body}"
    );
}

#[tokio::test]
async fn a_value_that_is_not_the_old_name_is_kept() {
    let (_dir, library) = library(&[(OLD, KEPT_SOURCE)]);
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(!is_error, "{body}");
    let written = std::fs::read_to_string(library.join(format!("{NEW}.kicad_mod"))).unwrap();
    assert_eq!(without_uuids(&written), without_uuids(KEPT));
    assert_eq!(body.get("value"), None, "{body}");
}

#[tokio::test]
async fn a_rename_that_changes_only_the_case_is_allowed() {
    let lower = SOURCE.replace(OLD, "ffc_fh12");
    let (_dir, library) = library(&[("ffc_fh12", &lower)]);
    let (is_error, body) = rename(&library, "ffc_fh12", "FFC_FH12").await;
    assert!(!is_error, "{body}");
    assert!(body.get("finished_earlier_rename").is_none(), "{body}");
    assert_eq!(
        body["value"],
        json!({ "previous": "ffc_fh12", "current": "FFC_FH12" }),
        "{body}"
    );
    // The name and the Value change; the 3D model path, which holds the old
    // name too, does not.
    let expected = lower
        .replacen("(footprint \"ffc_fh12\"", "(footprint \"FFC_FH12\"", 1)
        .replacen(
            "(property \"Value\" \"ffc_fh12\"",
            "(property \"Value\" \"FFC_FH12\"",
            1,
        );
    let files = files(&library);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "FFC_FH12.kicad_mod");
    assert!(files[0].1 == expected, "the renamed file differs");
    assert!(files[0].1.contains("ffc_fh12.step"));
}

#[cfg(unix)]
#[tokio::test]
async fn case_only_rename_refuses_the_existing_link_before_moving_it() {
    assert_case_only_rename_refuses_link(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn interrupted_case_only_rename_refuses_a_link_at_the_new_name() {
    assert_case_only_rename_refuses_link(true).await;
}

#[cfg(unix)]
async fn assert_case_only_rename_refuses_link(interrupted: bool) {
    let (dir, library) = library(&[]);
    let upper = OLD.to_ascii_uppercase();
    let (linked, absent) = if interrupted {
        (upper.as_str(), OLD)
    } else {
        (OLD, upper.as_str())
    };
    let target = dir.path().join("standalone.kicad_mod");
    std::fs::write(&target, SOURCE).unwrap();
    let link = library.join(format!("{linked}.kicad_mod"));
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let (error, body) = rename(&library, OLD, &upper).await;
    assert!(error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_write_target", "{body}");
    assert_eq!(body["error"]["path"], json!(link), "{body}");
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    let entries = files(&library);
    assert_eq!(entries.len(), 1);
    assert_ne!(entries[0].0, format!("{absent}.kicad_mod"));
    assert_eq!(std::fs::read(target).unwrap(), SOURCE.as_bytes());
}

#[tokio::test]
async fn a_name_already_in_the_library_is_refused() {
    let (_dir, library) = library(&[(OLD, SOURCE), ("Other", OTHER)]);
    let before = files(&library);
    for taken in ["Other", "OTHER", "other"] {
        let (is_error, body) = rename(&library, OLD, taken).await;
        assert!(is_error, "{taken}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "new_name", "{body}");
        assert_eq!(files(&library), before, "{taken}: nothing may change");
    }
}

#[tokio::test]
async fn a_name_kicad_cannot_use_is_refused() {
    let (_dir, library) = library(&[(OLD, SOURCE)]);
    let before = files(&library);
    let mut names = vec![
        "", " FFC", "FFC ", "a/b", "a\\b", "a:b", "a%b", "a$b", "a<b", "a>b", "a\"b", "a\tb",
        "a\nb",
    ];
    if cfg!(windows) {
        names.extend(["a*b", "a?b", "a|b", "NUL", "con.x", "Com1"]);
    }
    for name in names {
        let (is_error, body) = rename(&library, OLD, name).await;
        assert!(is_error, "{name:?}");
        assert_eq!(body["error"]["field"], "new_name", "{name:?}: {body}");
        assert_eq!(files(&library), before, "{name:?}: nothing may change");
    }
}

#[tokio::test]
async fn a_footprint_or_library_that_is_not_there_is_refused() {
    let (dir, library) = library(&[(OLD, SOURCE)]);
    let before = files(&library);

    let (_, body) = rename(&library, "Missing", NEW).await;
    assert_eq!(body["error"]["field"], "footprint_name", "{body}");
    let (_, body) = rename(&library, &OLD.to_lowercase(), NEW).await;
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("differs only in case"),
        "{body}"
    );
    let (_, body) = rename(&library, OLD, OLD).await;
    assert_eq!(body["error"]["field"], "new_name", "{body}");

    let (_, body) = rename(&dir.path().join("Missing.pretty"), OLD, NEW).await;
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    let (_, body) = rename(dir.path(), OLD, NEW).await;
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(files(&library), before);
}

#[tokio::test]
async fn a_pre_kicad_6_footprint_is_refused() {
    let module = "(module Old (layer F.Cu) (tedit 5B307E4C))\n";
    let (_dir, library) = library(&[("Old", module)]);
    let (is_error, body) = rename(&library, "Old", "New").await;
    assert!(is_error);
    assert!(body.to_string().contains("kicad-cli fp upgrade"), "{body}");
    assert_eq!(
        files(&library),
        [("Old.kicad_mod".to_string(), module.to_string())]
    );
}

/// The old file changed after it was read: the new file is taken back, and
/// the old one is left as the other program saved it.
#[tokio::test]
async fn a_footprint_saved_during_the_rename_is_left_and_nothing_renamed() {
    let (_dir, library) = library(&[(OLD, SOURCE)]);
    let saved = SOURCE.replace("(layer \"F.Cu\")", "(layer \"B.Cu\")");
    copperpour_sexp::writer::test_hooks::save_before_compare(
        &library.join(format!("{OLD}.kicad_mod")),
        saved.clone(),
    );
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(files(&library), [(format!("{OLD}.kicad_mod"), saved)]);
}

/// The old file changed after it was read, and the new file is taken back,
/// but the directory sync after that fails: whether the new file's removal is
/// durable is not known, so the outcome is uncertain, not a conflict. The old
/// file is left as the other program saved it.
#[tokio::test]
async fn a_sync_failure_after_taking_the_new_file_back_is_uncertain() {
    let (_dir, library) = library(&[(OLD, SOURCE)]);
    let saved = SOURCE.replace("(layer \"F.Cu\")", "(layer \"B.Cu\")");
    copperpour_sexp::writer::test_hooks::save_before_compare(
        &library.join(format!("{OLD}.kicad_mod")),
        saved.clone(),
    );
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(
        &library.join(format!("{NEW}.kicad_mod")),
    );
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body.to_string()
            .contains("the directory sync after that failed"),
        "{body}"
    );
    assert_eq!(files(&library), [(format!("{OLD}.kicad_mod"), saved)]);
}

/// While another `rename_footprint` or `delete_footprint` call holds the
/// library, a rename waits and writes nothing, so a delete cannot remove its
/// new file before it has removed the old one; once released, it completes.
#[test]
fn a_rename_waits_for_another_call_on_the_library() {
    let (_dir, library) = library(&[(OLD, SOURCE)]);
    let held = copperpour_sexp::lock_folder_exclusive(&library).unwrap();
    let waiting = library.clone();
    let call = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(rename(&waiting, OLD, NEW))
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !call.is_finished(),
        "the rename did not wait for the library"
    );
    assert_eq!(
        files(&library),
        [(format!("{OLD}.kicad_mod"), SOURCE.to_string())]
    );
    drop(held);
    let (is_error, body) = call.join().unwrap();
    assert!(!is_error, "{body}");
    assert_eq!(files(&library).len(), 1);
    assert!(library.join(format!("{NEW}.kicad_mod")).is_file());
}

/// A directory sync that fails after the old file is removed leaves the
/// rename done but its durability unknown: the answer says the old file was
/// removed, and does not ask for a call that would only refuse the old name.
#[tokio::test]
async fn a_sync_failure_after_the_old_file_is_removed_is_uncertain() {
    let (_dir, library) = library(&[(OLD, SOURCE)]);
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(
        &library.join(format!("{OLD}.kicad_mod")),
    );
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let text = body.to_string();
    assert!(text.contains("was removed"), "{body}");
    assert!(!text.contains("again to finish"), "{body}");
    assert_eq!(files(&library).len(), 1);
    assert!(library.join(format!("{NEW}.kicad_mod")).is_file());
}

/// A rename that stopped after writing the new file is finished by the next
/// call, which removes the old file.
#[tokio::test]
async fn an_interrupted_rename_is_finished() {
    let renamed = renamed_source(SOURCE, OLD, NEW).unwrap().text;
    let (_dir, library) = library(&[(OLD, SOURCE), (NEW, &renamed)]);
    let (is_error, body) = rename(&library, OLD, NEW).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["finished_earlier_rename"], true, "{body}");
    assert_eq!(files(&library), [(format!("{NEW}.kicad_mod"), renamed)]);

    // A new file that holds something else is a name in use.
    let (_other_dir, taken) = self::library(&[(OLD, SOURCE), (NEW, OTHER)]);
    let (_, body) = rename(&taken, OLD, NEW).await;
    assert_eq!(body["error"]["field"], "new_name", "{body}");
}

/// The stock footprint as `ffc_fh12`, and as KiCad renames it to `FFC_FH12`:
/// the name and the Value change, the 3D model path does not.
fn lower_and_upper() -> (String, String) {
    let lower = SOURCE.replace(OLD, "ffc_fh12");
    let upper = lower
        .replacen("(footprint \"ffc_fh12\"", "(footprint \"FFC_FH12\"", 1)
        .replacen(
            "(property \"Value\" \"ffc_fh12\"",
            "(property \"Value\" \"FFC_FH12\"",
            1,
        );
    (lower, upper)
}

/// A case-only rename renames the file before rewriting it, so one that
/// stopped in between leaves the original text under the new file name. The
/// next call finishes it from that text and reports the Value it changed, as
/// an uninterrupted rename does (#668 review).
#[tokio::test]
async fn an_interrupted_case_only_rename_is_finished_with_its_value() {
    let (lower, upper) = lower_and_upper();
    let (_dir, library) = library(&[("FFC_FH12", &lower)]);
    let (is_error, body) = rename(&library, "ffc_fh12", "FFC_FH12").await;
    assert!(!is_error, "{body}");
    assert_eq!(body["finished_earlier_rename"], true, "{body}");
    assert_eq!(
        body["value"],
        json!({ "previous": "ffc_fh12", "current": "FFC_FH12" }),
        "{body}"
    );
    let files = files(&library);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "FFC_FH12.kicad_mod");
    assert!(files[0].1 == upper, "the finished file differs");

    // A file under the new name that holds some other name is not taken for
    // an interrupted rename.
    let (_other_dir, other) = self::library(&[("FFC_FH12", OTHER)]);
    let (_, body) = rename(&other, "ffc_fh12", "FFC_FH12").await;
    assert_eq!(body["error"]["field"], "footprint_name", "{body}");
}

/// A case-only rename that an earlier version stopped after rewriting the
/// file, before renaming it, is finished too. Its old Value is gone, so the
/// answer has none.
#[tokio::test]
async fn a_case_only_rename_rewritten_before_its_rename_is_finished() {
    let (_, upper) = lower_and_upper();
    let (_dir, library) = library(&[("ffc_fh12", &upper)]);
    let (is_error, body) = rename(&library, "ffc_fh12", "FFC_FH12").await;
    assert!(!is_error, "{body}");
    assert_eq!(body["finished_earlier_rename"], true, "{body}");
    assert!(body.get("value").is_none(), "{body}");
    let files = files(&library);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "FFC_FH12.kicad_mod");
    assert!(files[0].1 == upper, "the finished file differs");
}

/// A footprint saved while a case-only rename has renamed its file but not
/// yet rewritten it keeps what was saved, and its file gets its old name
/// back, so nothing is renamed.
#[tokio::test]
async fn a_footprint_saved_during_a_case_only_rename_keeps_its_name() {
    let (lower, _) = lower_and_upper();
    let (_dir, library) = library(&[("ffc_fh12", &lower)]);
    let saved = lower.replace("(layer \"F.Cu\")", "(layer \"B.Cu\")");
    copperpour_sexp::writer::test_hooks::save_before_compare(
        &library.join("FFC_FH12.kicad_mod"),
        saved.clone(),
    );
    let (is_error, body) = rename(&library, "ffc_fh12", "FFC_FH12").await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(files(&library), [("ffc_fh12.kicad_mod".to_string(), saved)]);
}

#[test]
fn an_older_footprint_s_value_text_is_renamed_too() {
    let old = "(footprint \"A\" (version 20210108) (layer \"F.Cu\")\n  (fp_text reference \"REF**\" (at 0 0) (layer \"F.SilkS\"))\n  (fp_text value \"A\" (at 0 1) (layer \"F.Fab\"))\n)\n";
    let renamed = renamed_source(old, "A", "B").unwrap();
    assert_eq!(
        renamed.text,
        old.replace("(footprint \"A\"", "(footprint \"B\"")
            .replace("(fp_text value \"A\"", "(fp_text value \"B\"")
    );
    assert_eq!(renamed.value, Some(("A".to_string(), "B".to_string())));
}
