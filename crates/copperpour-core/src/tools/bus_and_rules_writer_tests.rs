//! The bus tools and `set_layer_constraints` against a save between their
//! read and their write (#200).
//!
//! Each read the file, built its edit in memory and replaced the file
//! unconditionally, so a schematic or `.kicad_dru` saved in between went back
//! to the older read while both calls reported success. Driven through served
//! `tools/call`. The sheet is the KiCad-saved `label_move_kicad10.kicad_sch`
//! (see its README), whose R1 the fan-out case connects.

use crate::tools::project_file_writer_tests::{body_of, handler_talking_to, served_call, text_of};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const SHEET: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/label_move_kicad10.kicad_sch"
);

const BUS_TOOLS: [&str; 4] = [
    "add_bus",
    "batch_add_bus",
    "add_bus_entry",
    "connect_pins_to_bus",
];

fn bus_arguments(tool: &str, sheet: &Path) -> Value {
    let mut arguments = match tool {
        "add_bus" => json!({ "x1": 50.8, "y1": 20.32, "x2": 101.6, "y2": 20.32 }),
        "batch_add_bus" => {
            json!({ "buses": [{ "x1": 50.8, "y1": 20.32, "x2": 101.6, "y2": 20.32 }] })
        }
        "add_bus_entry" => json!({ "x": 60.96, "y": 17.78 }),
        "connect_pins_to_bus" => json!({
            "bus_y": 20.32,
            "connections": [{ "reference": "R1", "pin_number": "1", "net": "D0" }]
        }),
        other => panic!("no arguments for {other}"),
    };
    arguments["schematic"] = json!(sheet.to_string_lossy());
    arguments
}

/// Calls `tool` with a save of `newer` armed between its read and its write,
/// and checks it refused as `conflict` and kept `newer` byte for byte.
async fn assert_refused_and_kept(tool: &str, arguments: Value, file: &Path, newer: &str) {
    crate::tools::write_hook::set(newer.to_string());
    let result = served_call(&handler_talking_to("").await, tool, arguments).await;

    assert!(
        !crate::tools::write_hook::armed(),
        "{tool} bypassed the revision-checked write"
    );
    assert!(result.is_error, "{tool} reported success over a newer save");
    let body = body_of(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{tool}: {body}");
    assert_eq!(
        body["error"]["paths"],
        json!([file.display().to_string()]),
        "{tool}: {body}"
    );
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        newer,
        "{tool} replaced the newer save"
    );
}

fn sheet_copy() -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("label_move_kicad10.kicad_sch");
    std::fs::copy(SHEET, &sheet).unwrap();
    let source = std::fs::read_to_string(&sheet).unwrap();
    (dir, sheet, source)
}

#[tokio::test]
async fn each_bus_tool_refuses_a_sheet_saved_after_its_read() {
    for tool in BUS_TOOLS {
        let (_dir, sheet, source) = sheet_copy();
        // Another writer's no-connect, which the older read does not hold.
        let newer = crate::tools::sch_wiring::insert_before_close(
            &source,
            "(no_connect (at 25.4 25.4) (uuid \"2a6f7d1e-8f0b-4c55-9a4e-3f1c2b7d6e90\"))",
        );
        assert_refused_and_kept(tool, bus_arguments(tool, &sheet), &sheet, &newer).await;
    }
}

#[tokio::test]
async fn each_bus_tool_still_writes_an_unchanged_sheet() {
    for tool in BUS_TOOLS {
        let (_dir, sheet, source) = sheet_copy();
        let result = served_call(
            &handler_talking_to("").await,
            tool,
            bus_arguments(tool, &sheet),
        )
        .await;

        assert!(!result.is_error, "{tool}: {}", text_of(&result));
        let written = std::fs::read_to_string(&sheet).unwrap();
        let tag = match tool {
            "add_bus_entry" => "(bus_entry",
            "connect_pins_to_bus" => "(label \"D0\"",
            // `(bus` alone would also count a bus entry.
            _ => "(bus\n",
        };
        assert!(
            written.matches(tag).count() > source.matches(tag).count(),
            "{tool} did not write its item"
        );
    }
}

/// A sheet removed or renamed after the read changed too: `conflict`, and no
/// file is written in its place.
/// Also when its whole folder went, and with nothing to write.
#[tokio::test]
async fn a_sheet_removed_after_its_read_is_a_conflict() {
    for (case, remove_folder, changed) in [
        ("file removed, an edit to write", false, true),
        ("file removed, nothing to write", false, false),
        ("folder removed, an edit to write", true, true),
    ] {
        let (dir, sheet, source) = sheet_copy();
        let folder = dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let sheet = {
            let moved = folder.join(sheet.file_name().unwrap());
            std::fs::rename(&sheet, &moved).unwrap();
            moved
        };
        if remove_folder {
            std::fs::remove_dir_all(&folder).unwrap();
        } else {
            std::fs::remove_file(&sheet).unwrap();
        }
        let next = if changed {
            crate::tools::sch_wiring::insert_before_close(
                &source,
                "(no_connect (at 25.4 25.4) (uuid \"2a6f7d1e-8f0b-4c55-9a4e-3f1c2b7d6e90\"))",
            )
        } else {
            source.clone()
        };

        let refusal =
            crate::tools::replace_if_unchanged(&sheet, "schematic", "add_bus", &source, next)
                .unwrap()
                .unwrap_or_else(|| panic!("{case}: no refusal"));

        assert_eq!(body_of(&refusal)["error"]["kind"], "conflict", "{case}");
        assert!(!sheet.exists(), "{case}");
    }
}

/// A call with nothing to add leaves the sheet's bytes alone.
#[tokio::test]
async fn bus_tools_with_nothing_to_add_do_not_write() {
    for (tool, mut arguments) in [
        ("batch_add_bus", json!({ "buses": [] })),
        (
            "connect_pins_to_bus",
            json!({ "bus_y": 20.32, "connections": [{ "reference": "R9", "pin_number": "1", "net": "D0" }] }),
        ),
    ] {
        let (_dir, sheet, source) = sheet_copy();
        arguments["schematic"] = json!(sheet.to_string_lossy());

        let result = served_call(&handler_talking_to("").await, tool, arguments).await;

        assert!(!result.is_error, "{tool}: {}", text_of(&result));
        assert_eq!(std::fs::read_to_string(&sheet).unwrap(), source, "{tool}");
    }
}

/// #1319's steps: a symbolic link to a closed sheet, in another directory,
/// passed to `add_wire` and to each bus tool. Every tool refuses it as
/// `invalid_write_target`; the link stays a link to the sheet and the sheet
/// keeps its bytes. The bus tools used to rename their file over the link
/// (#1238).
#[cfg(unix)]
#[tokio::test]
async fn add_wire_and_the_bus_tools_refuse_a_symlinked_sheet() {
    let wire = json!({ "x1": 50.8, "y1": 20.32, "x2": 101.6, "y2": 20.32 });
    for (tool, arguments) in std::iter::once(("add_wire", wire))
        .chain(BUS_TOOLS.map(|tool| (tool, bus_arguments(tool, Path::new("")))))
    {
        let (_dir, sheet, source) = sheet_copy();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("linked.kicad_sch");
        std::os::unix::fs::symlink(&sheet, &link).unwrap();
        let mut arguments = arguments;
        arguments["schematic"] = json!(link.to_string_lossy());

        let handler = handler_talking_to("").await;
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
        let result = served_call(&handler, tool, arguments).await;

        assert!(result.is_error, "{tool} wrote through the link");
        let body = body_of(&result);
        assert_eq!(
            body["error"]["kind"], "invalid_write_target",
            "{tool}: {body}"
        );
        let message = text_of(&result);
        assert!(
            message.contains("wrote nothing") && message.contains("not a symbolic link"),
            "{tool}: {message}"
        );
        // An expected refusal, not a failure to report.
        #[cfg(feature = "issue-reporting")]
        assert!(reporter.list_pending().is_empty(), "{tool} was captured");
        assert!(
            std::fs::symlink_metadata(&link).unwrap().is_symlink(),
            "{tool} replaced the link"
        );
        assert_eq!(std::fs::read_link(&link).unwrap(), sheet, "{tool}");
        assert_eq!(std::fs::read_to_string(&sheet).unwrap(), source, "{tool}");
    }
}

/// `replace_if_unchanged` answers a link with the refusal itself, as it
/// answers a conflict, so a caller that maps the writer's errors its own way
/// still reports that nothing was written.
#[cfg(unix)]
#[test]
fn replace_if_unchanged_refuses_a_link_with_a_result() {
    let (_dir, sheet, source) = sheet_copy();
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("linked.kicad_sch");
    std::os::unix::fs::symlink(&sheet, &link).unwrap();
    let next = crate::tools::sch_wiring::insert_before_close(
        &source,
        "(no_connect (at 25.4 25.4) (uuid \"2a6f7d1e-8f0b-4c55-9a4e-3f1c2b7d6e90\"))",
    );

    let refusal = crate::tools::replace_if_unchanged(&link, "schematic", "add_bus", &source, next)
        .expect("a refusal, not an error")
        .expect("a refusal");

    assert_eq!(body_of(&refusal)["error"]["kind"], "invalid_write_target");
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(&sheet).unwrap(), source);
}

/// With nothing to write, `replace_if_unchanged` only rereads the file: the
/// sheet keeps its bytes and its modification time, which a rewrite of the
/// same bytes would not keep. No bus tool calls it with nothing to add, so
/// this is checked on the function itself.
#[test]
fn replace_if_unchanged_with_nothing_to_write_leaves_the_file_alone() {
    let (_dir, sheet, source) = sheet_copy();
    let old = crate::tools::design_rules_tests::backdate(&sheet);

    let answer =
        crate::tools::replace_if_unchanged(&sheet, "schematic", "add_bus", &source, source.clone())
            .unwrap();

    assert!(
        answer.is_none(),
        "{}",
        answer.as_ref().map(text_of).unwrap_or_default()
    );
    assert_eq!(std::fs::read_to_string(&sheet).unwrap(), source);
    let modified = std::fs::metadata(&sheet).unwrap().modified().unwrap();
    assert_eq!(modified, old, "the sheet was rewritten");
}

/// Another program saving the sheet while the new file is being staged, after
/// the first comparison, wins: `conflict`, and its save is kept (#1238).
#[tokio::test]
async fn a_save_while_the_new_sheet_is_staged_wins() {
    let (_dir, sheet, source) = sheet_copy();
    let newer = crate::tools::sch_wiring::insert_before_close(
        &source,
        "(no_connect (at 25.4 25.4) (uuid \"2a6f7d1e-8f0b-4c55-9a4e-3f1c2b7d6e90\"))",
    );
    let handler = handler_talking_to("").await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    copperpour_sexp::writer::test_hooks::save_before_final_check(&sheet, newer.clone());

    let result = served_call(&handler, "add_bus", bus_arguments("add_bus", &sheet)).await;

    assert!(
        !copperpour_sexp::writer::test_hooks::armed(&sheet),
        "the save before the final check did not run"
    );
    let body = body_of(&result);
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    let message = text_of(&result);
    assert!(
        message.contains("changed after Copperpour read it, so add_bus wrote nothing"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(&sheet).unwrap(), newer);
    // An expected refusal, not a failure to report.
    #[cfg(feature = "issue-reporting")]
    assert!(reporter.list_pending().is_empty());
}

/// A directory sync that fails after the rename has published the new sheet
/// is `mutation_outcome_uncertain`, not a handler error: the bus is already
/// in the file (#1238).
#[tokio::test]
async fn a_failure_after_the_rename_is_an_uncertain_outcome() {
    let (_dir, sheet, source) = sheet_copy();
    let handler = handler_talking_to("").await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&sheet);

    let result = served_call(&handler, "add_bus", bus_arguments("add_bus", &sheet)).await;

    assert!(!copperpour_sexp::writer::test_hooks::armed(&sheet));
    let body = body_of(&result);
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    let message = text_of(&result);
    assert!(
        message.contains("add_bus committed a mutation")
            && message.contains("reload and inspect it before retrying"),
        "{message}"
    );
    let written = std::fs::read_to_string(&sheet).unwrap();
    assert!(written.matches("(bus\n").count() > source.matches("(bus\n").count());
    // Possibly applied work stays reportable: one pending report.
    #[cfg(feature = "issue-reporting")]
    {
        let pending = reporter.list_pending();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].payload.tool.as_deref(), Some("add_bus"));
        assert_eq!(
            pending[0].payload.error_kind.as_deref(),
            Some("mutation_outcome_uncertain")
        );
    }
}

const LAYER_RULE: &str = "copperpour:F.Cu:clearance";

fn rules_arguments(board: &Path) -> Value {
    json!({ "board": board.to_string_lossy(), "layer": "F.Cu", "min_clearance": 0.3 })
}

/// A rules file another writer saved: a hand-written rule this call must keep.
const NEWER_RULES: &str =
    "(version 1)\n(rule \"hand_written\"\n\t(constraint clearance (min 0.5mm)))\n";

#[tokio::test]
async fn set_layer_constraints_refuses_a_rules_file_saved_after_its_read() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let rules = dir.path().join("board.kicad_dru");
    std::fs::write(&rules, "(version 1)\n").unwrap();

    assert_refused_and_kept(
        "set_layer_constraints",
        rules_arguments(&board),
        &rules,
        NEWER_RULES,
    )
    .await;
}

/// No rules file at the read: the write creates one, and does not replace a
/// file that appeared in between.
#[tokio::test]
async fn set_layer_constraints_refuses_a_rules_file_created_after_its_read() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let rules = dir.path().join("board.kicad_dru");

    assert_refused_and_kept(
        "set_layer_constraints",
        rules_arguments(&board),
        &rules,
        NEWER_RULES,
    )
    .await;
}

#[tokio::test]
async fn set_layer_constraints_creates_then_updates_its_rules_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let rules = dir.path().join("board.kicad_dru");
    let handler = handler_talking_to("").await;

    for _ in 0..2 {
        let result = served_call(&handler, "set_layer_constraints", rules_arguments(&board)).await;
        assert!(!result.is_error, "{}", text_of(&result));
    }

    let written = std::fs::read_to_string(&rules).unwrap();
    assert!(written.starts_with("(version 1)"), "{written}");
    assert!(!written.contains("konnect:"), "{written}");
    assert_eq!(written.matches(LAYER_RULE).count(), 1, "{written}");
}

#[tokio::test]
async fn set_layer_constraints_migrates_legacy_konnect_rules_through_served_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/specctra_two_resistors.kicad_pcb"
        ),
        &board,
    )
    .unwrap();
    let rules = dir.path().join("board.kicad_dru");
    std::fs::write(
        &rules,
        "\
(version 1)

(rule \"before\"
  (constraint clearance (min 0.15mm)))

(rule \"konnect:F.Cu:clearance\"
  (constraint clearance (min 0.25mm))
  (layer \"F.Cu\"))

(rule \"konnect:F.Cu:track_width\"
  (constraint track_width (min 0.2mm))
  (layer \"F.Cu\"))

(rule \"after\"
  (constraint clearance (min 0.5mm)))
",
    )
    .unwrap();
    let handler = handler_talking_to("").await;

    let result = served_call(
        &handler,
        "set_layer_constraints",
        json!({
            "board": board.to_string_lossy(),
            "layer": "F.Cu",
            "min_clearance": 0.35,
            "min_trace_width": 0.3
        }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));

    let written = std::fs::read_to_string(&rules).unwrap();
    assert!(!written.contains("konnect:F.Cu:"), "{written}");

    let listed = served_call(
        &handler,
        "list_custom_rules",
        json!({ "board": board.to_string_lossy() }),
    )
    .await;
    assert!(!listed.is_error, "{}", text_of(&listed));
    let body = body_of(&listed);
    assert_eq!(body["faults"], json!([]), "{body}");
    let names: Vec<&str> = body["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| rule["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "before",
            "copperpour:F.Cu:clearance",
            "copperpour:F.Cu:track_width",
            "after",
        ]
    );
}

#[tokio::test]
async fn set_layer_constraints_refuses_comment_only_rules_file_through_served_dispatch_without_report(
) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/specctra_two_resistors.kicad_pcb"
        ),
        &board,
    )
    .unwrap();
    let rules = dir.path().join("board.kicad_dru");
    std::fs::write(&rules, "# notes\n").unwrap();

    let handler = handler_talking_to("").await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    #[cfg(feature = "issue-reporting")]
    {
        let config = reporter.effective_config();
        assert!(config.enabled && config.capture && !config.automatic);
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    let result = served_call(&handler, "set_layer_constraints", rules_arguments(&board)).await;

    assert!(result.is_error, "{}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["operation"], "set_layer_constraints",
        "{body}"
    );
    let reasons = body["error"]["reasons"].as_array().unwrap();
    assert!(
        reasons
            .iter()
            .filter_map(|reason| reason.as_str())
            .any(|reason| reason.contains("the file must open with (version 1)")),
        "{body}"
    );
    assert!(
        text_of(&result).contains("the file must open with (version 1)"),
        "{}",
        text_of(&result)
    );
    assert_eq!(std::fs::read_to_string(&rules).unwrap(), "# notes\n");
    #[cfg(feature = "issue-reporting")]
    {
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn set_layer_constraints_refuses_directory_board_through_served_dispatch_without_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::create_dir(&board).unwrap();
    let rules = board.with_extension("kicad_dru");
    std::fs::write(&rules, "(version 1)\n").unwrap();

    let handler = handler_talking_to("").await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    #[cfg(feature = "issue-reporting")]
    {
        let config = reporter.effective_config();
        assert!(config.enabled && config.capture && !config.automatic);
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    let result = served_call(&handler, "set_layer_constraints", rules_arguments(&board)).await;

    assert!(result.is_error, "{}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "board", "{body}");
    assert!(
        body["message"].as_str().unwrap_or("").contains("directory"),
        "{body}"
    );
    assert_eq!(std::fs::read(&rules).unwrap(), b"(version 1)\n");
    #[cfg(feature = "issue-reporting")]
    {
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
