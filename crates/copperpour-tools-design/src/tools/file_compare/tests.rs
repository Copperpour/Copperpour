//! `kicad-cli` is a script that answers with what KiCad 11.0.0-rc1 wrote for the
//! boards that `board_diff_kicad11/README.md` describes.
#![cfg(unix)]

use super::TOOL;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::test_support::{
    RecordingCaptureSink, core_fixture, ok_json, result_json, served_call, write_executable_script,
};
use crate::tools::ServerConfig;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

struct Served {
    handler: copperpour_tool_api::mcp::handler::McpHandler,
    reports: Arc<RecordingCaptureSink>,
    dir: tempfile::TempDir,
}

impl Served {
    /// A server whose kicad-cli prints `version` and runs `diff` for a diff.
    /// `$5` is the format, `$7` the output, `$8` and `$9` the two files.
    async fn new(version: &str, diff: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("kicad-cli");
        let script = format!(
            "#!/bin/sh\nset -- x \"$@\"\necho \"$*\" >> '{log}'\n\
             if [ \"$2\" = version ]; then echo '{version}'; exit; fi\n\
             [ -n \"$KICAD_CONFIG_HOME\" ] || exit 9\n{diff}\n",
            log = dir.path().join("calls").display(),
        );
        write_executable_script(&cli, script);
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: cli.to_str().unwrap().into(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        for board in ["before.kicad_pcb", "after.kicad_pcb"] {
            std::fs::write(dir.path().join(board), "(kicad_pcb)").unwrap();
        }
        let reports = RecordingCaptureSink::install(&handler);
        Self {
            handler,
            reports,
            dir,
        }
    }

    async fn with_differences() -> Self {
        let fixture = core_fixture("board_diff_kicad11");
        let diff = format!("cp '{}'/diff.$5 \"$7\"; exit 5", fixture.display());
        Self::new("11.0.0", &diff).await
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    async fn compare(&self, before: &str, after: &str, more: Value) -> CallToolResult {
        let mut args = json!({ "before": self.path(before), "after": self.path(after) });
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        served_call(&self.handler, TOOL, args).await
    }

    async fn compare_boards(&self, more: Value) -> CallToolResult {
        self.compare("before.kicad_pcb", "after.kicad_pcb", more)
            .await
    }

    /// The refusal of a comparison, which is not reported as a failure.
    fn refusal(&self, result: CallToolResult) -> Value {
        let refused = result_json(&result);
        assert!(self.reports.captured().is_empty(), "{refused}");
        refused["error"].clone()
    }

    /// The formats KiCad was asked for.
    fn formats(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .filter_map(|call| call.split(' ').nth(4).map(str::to_owned))
            .collect()
    }
}

#[tokio::test]
async fn a_board_comparison_lists_each_change_with_its_old_and_new_values() {
    let served = Served::with_differences().await;
    let answer = ok_json(&served.compare_boards(json!({})).await);
    assert_eq!(answer["differences_found"], true);
    assert_eq!(
        answer["counts"],
        json!({ "added": 1, "removed": 1, "modified": 2 })
    );
    assert_eq!(
        answer["counts_by_type"],
        json!({ "FOOTPRINT": { "modified": 1 },
            "PCB_TRACK": { "added": 1, "removed": 1, "modified": 1 } })
    );
    // KiCad ran in the C locale: its text has the lengths but lost both values
    // of the angle and "10kΩ".
    let id = |last: u32| format!("/00000000-0000-4000-8000-{last:012}");
    let value = json!({ "name": "Text", "before": "4k7", "after": "10kΩ" });
    assert_eq!(
        answer["changes"],
        json!([
            { "change": "modified", "type": "FOOTPRINT", "id": id(1), "name": "R1",
              "box_mm": { "x": 52.89881, "y": 37.419699, "width": 5.154762, "height": 5.160602 },
              "properties": [
                  { "name": "Orientation", "before": "0.0°", "after": "30.0°" },
                  { "name": "Position X", "before": "50 mm", "after": "55 mm" },
                  { "name": "Value", "before": "4k7", "after": "10kΩ" },
              ],
              "items": [{ "change": "modified", "type": "Value", "name": "R1",
                  "id": id(1) + "/22fc83f9-cfea-84b9-078b-61115016964d",
                  "properties": [value, value] }] },
            { "change": "modified", "type": "PCB_TRACK", "id": id(20), "name": "/SDA",
              "box_mm": { "x": 59.825, "y": 39.825, "width": 40.350001, "height": 0.350001 },
              "properties": [{ "name": "Width", "before": "0.2 mm", "after": "0.35 mm" }] },
            { "change": "removed", "type": "PCB_TRACK", "id": id(21), "name": "/SDA",
              "box_mm": { "x": 99.9, "y": 39.9, "width": 0.200001, "height": 10.200001 } },
            { "change": "added", "type": "PCB_TRACK", "id": id(22), "name": "/SDA",
              "box_mm": { "x": 439.9, "y": 29.9, "width": 20.200001, "height": 0.200001 } },
        ])
    );
    let note = answer["not_compared"].as_str().unwrap();
    assert!(note.contains("another net"), "{note}");
    let calls = std::fs::read_to_string(served.path("calls")).unwrap();
    let files = format!(
        " {} {}",
        served.path("before.kicad_pcb").display(),
        served.path("after.kicad_pcb").display()
    );
    assert!(calls.contains("x pcb diff --format json -o "), "{calls}");
    assert!(
        calls.lines().skip(1).all(|call| call.ends_with(&files)),
        "{calls}"
    );
}

#[tokio::test]
async fn a_limit_cuts_the_list_and_not_the_counts() {
    let served = Served::with_differences().await;
    let answer = ok_json(&served.compare_boards(json!({ "limit": 0 })).await);
    assert_eq!(answer["counts"]["modified"], 2);
    assert_eq!(answer["changes"], json!([]));
    assert_eq!(answer["changes_truncated"], true);
    assert_eq!(served.formats(), ["json"]);
}

#[tokio::test]
async fn equal_boards_differ_in_nothing_and_still_name_what_was_not_compared() {
    let served = Served::new("11.0.0", r#"echo '{"changes":[]}' > "$7""#).await;
    let answer = ok_json(&served.compare_boards(json!({})).await);
    assert_eq!(answer["differences_found"], false);
    assert_eq!(
        answer["counts"],
        json!({ "added": 0, "removed": 0, "modified": 0 })
    );
    assert!(answer["not_compared"].is_string(), "{answer}");
}

#[tokio::test]
async fn an_image_comes_with_a_board_comparison_only() {
    let served = Served::with_differences().await;
    let result = served
        .compare_boards(json!({ "include_image": true }))
        .await;
    assert!(!result.is_error);
    assert!(
        matches!(&result.content[1], ToolContent::Image { mime_type, .. } if mime_type == "image/png")
    );
    assert_eq!(served.formats(), ["json", "text", "svg"]);

    for name in ["a.kicad_sym", "b.kicad_sym"] {
        std::fs::write(served.path(name), "").unwrap();
    }
    let more = json!({ "include_image": true });
    let refused = served.refusal(served.compare("a.kicad_sym", "b.kicad_sym", more).await);
    assert_eq!(refused["field"], "include_image");
}

#[tokio::test]
async fn libraries_are_compared_whole() {
    let served = Served::new("11.0.0", r#"echo '{"changes":[]}' > "$7""#).await;
    std::fs::create_dir(served.path("parts.pretty")).unwrap();
    let result = served.compare("parts.pretty", "parts.pretty", json!({}));
    let answer = ok_json(&result.await);
    assert_eq!(answer["document"], "footprint_library");
    assert_eq!(answer["not_compared"], Value::Null);
}

#[tokio::test]
async fn a_missing_kicad_or_kicad_10_is_refused_before_a_comparison() {
    let served = Served::new("10.0.9", "exit 1").await;
    let refused = served.refusal(served.compare_boards(json!({})).await);
    assert_eq!(refused["kind"], "unsupported_capability", "{refused}");
    assert_eq!(served.formats(), [""; 0]);

    std::fs::remove_file(served.path("kicad-cli")).unwrap();
    let refused = served.refusal(served.compare_boards(json!({})).await);
    assert_eq!(refused["kind"], "plan_blocked", "{refused}");
}

#[tokio::test]
async fn a_schematic_with_an_unreadable_child_sheet_is_refused() {
    let served = Served::new("11.0.0", r#"echo '{"changes":[]}' > "$7""#).await;
    let fixture = core_fixture("annotate_nested_hierarchy");
    for version in ["old", "new"] {
        std::fs::create_dir(served.path(version)).unwrap();
        for sheet in ["nested_pages.kicad_sch", "bank.kicad_sch", "cell.kicad_sch"] {
            std::fs::copy(fixture.join(sheet), served.path(version).join(sheet)).unwrap();
        }
    }
    let (old, new) = ("old/nested_pages.kicad_sch", "new/nested_pages.kicad_sch");
    let whole = ok_json(&served.compare(old, new, json!({})).await);
    assert_eq!(whole["document"], "schematic");

    // The grandchild of the newer version, then of the older one.
    std::fs::write(served.path("new/cell.kicad_sch"), "(kicad_sch").unwrap();
    let broken = served.refusal(served.compare(old, new, json!({})).await);
    assert_eq!(broken["kind"], "malformed_file", "{broken}");
    // As a merge conflict leaves it, which reads as a list of words.
    std::fs::write(served.path("new/cell.kicad_sch"), "<<<<<<< HEAD\n").unwrap();
    let conflict = served.refusal(served.compare(old, new, json!({})).await);
    assert_eq!(conflict["kind"], "malformed_file", "{conflict}");
    std::fs::remove_file(served.path("old/cell.kicad_sch")).unwrap();
    let missing = served.refusal(served.compare(old, new, json!({})).await);
    assert_eq!(missing["kind"], "file_not_found", "{missing}");
    assert_eq!(served.formats(), ["json"]);

    // A sheet that places itself, which only KiCad can judge.
    let own = r#"(kicad_sch (sheet (property "Sheetfile" "../old/own.kicad_sch")))"#;
    std::fs::write(served.path("old/own.kicad_sch"), own).unwrap();
    let own = "old/own.kicad_sch";
    ok_json(&served.compare(own, own, json!({})).await);
}

#[tokio::test]
async fn the_file_that_kicad_cannot_load_is_named() {
    for (argument, name) in [("$8", "before.kicad_pcb"), ("$9", "after.kicad_pcb")] {
        let diff = format!("echo \"Failed to load {argument}\" >&2; exit 3");
        let served = Served::new("11.0.0", &diff).await;
        let refused = served.refusal(served.compare_boards(json!({})).await);
        assert_eq!(refused["kind"], "malformed_file", "{refused}");
        let path = refused["path"].as_str().unwrap();
        assert!(path.ends_with(&format!("/{name}")), "{refused}");
    }

    let longer = "before.kicad_pcb.old.kicad_pcb";
    let served = Served::new("11.0.0", "echo \"Failed to load $9: broken\" >&2; exit 3").await;
    std::fs::write(served.path(longer), "(kicad_pcb)").unwrap();
    let refused = served.refusal(served.compare("before.kicad_pcb", longer, json!({})).await);
    assert!(
        refused["path"].as_str().unwrap().ends_with(longer),
        "{refused}"
    );

    let served = Served::new("11.0.0", "exit 3").await;
    let refused = served.refusal(served.compare_boards(json!({})).await);
    assert_eq!(refused["kind"], "malformed_file", "{refused}");
    let path = refused["path"].as_str().unwrap();
    assert!(path.contains("before.kicad_pcb or "), "{refused}");

    // Any other failure is not the file's, nor is a report that has no
    // differences where the exit code says there are some.
    for diff in ["exit 2", r#"echo '{"changes":[]}' > "$7"; exit 5"#] {
        let served = Served::new("11.0.0", diff).await;
        let failed = result_json(&served.compare_boards(json!({})).await);
        assert_eq!(failed["error"]["kind"], "handler_error", "{failed}");
    }
}

#[tokio::test]
async fn a_file_saved_between_two_runs_of_kicad_is_a_conflict() {
    let fixture = core_fixture("board_diff_kicad11");
    let sheets = core_fixture("annotate_nested_hierarchy");
    for (format, name, changed) in [
        ("text", "new.kicad_pcb", "new.kicad_pcb"),
        ("svg", "new.kicad_pcb", "new.kicad_pcb"),
        ("text", "new.pretty", "new.pretty/R.kicad_mod"),
        ("text", "nested_pages.kicad_sch", "cell.kicad_sch"),
    ] {
        // KiCad fails on what it finds then, which is not worth a report.
        let diff = format!(
            "if [ $5 = {format} ]; then echo >> \"$(dirname \"$0\")/{changed}\"; exit 3; fi\n\
             cp '{}'/diff.$5 \"$7\"; exit 5",
            fixture.display()
        );
        let served = Served::new("11.0.0", &diff).await;
        std::fs::create_dir(served.path("new.pretty")).unwrap();
        for file in ["new.kicad_pcb", "new.pretty/R.kicad_mod"] {
            std::fs::write(served.path(file), "").unwrap();
        }
        for sheet in ["nested_pages.kicad_sch", "bank.kicad_sch", "cell.kicad_sch"] {
            std::fs::copy(sheets.join(sheet), served.path(sheet)).unwrap();
        }
        let more = json!({ "include_image": format == "svg" });
        let refused = served.refusal(served.compare(name, name, more).await);
        assert_eq!(refused["kind"], "conflict", "{refused}");
        let path = refused["paths"][0].as_str().unwrap();
        assert!(path.ends_with(changed), "{refused}");
    }
}

#[tokio::test]
async fn paths_that_cannot_be_compared_are_refused_by_argument() {
    let served = Served::with_differences().await;
    std::fs::write(served.path("part.kicad_mod"), "").unwrap();
    std::fs::write(served.path("file.pretty"), "").unwrap();
    for folder in ["parts.pretty", "folder.kicad_pcb"] {
        std::fs::create_dir(served.path(folder)).unwrap();
    }
    let board = "before.kicad_pcb";
    for (before, after, kind, field) in [
        (
            "part.kicad_mod",
            "part.kicad_mod",
            "invalid_argument",
            "before",
        ),
        ("parts.pretty", "file.pretty", "invalid_argument", "after"),
        (board, "folder.kicad_pcb", "invalid_argument", "after"),
        (board, "parts.pretty", "invalid_argument", "after"),
        (board, "gone.kicad_pcb", "file_not_found", ""),
        ("parts.pretty", "gone.pretty", "file_not_found", ""),
    ] {
        let refused = served.refusal(served.compare(before, after, json!({})).await);
        assert_eq!(refused["kind"], kind, "{refused}");
        assert_eq!(refused["field"].as_str().unwrap_or(""), field, "{refused}");
    }
    assert_eq!(served.formats(), [""; 0]);
}

/// A layer renamed to what the C locale cannot write is blank in KiCad's text.
#[test]
fn a_value_that_kicad_shows_blank_is_given_raw() {
    let layer = json!({ "type": "layer", "v": 4 });
    assert_eq!(super::value(&layer, Some("In1.Cu")), "In1.Cu");
    assert_eq!(super::value(&layer, Some("")), "4 (KiCad's internal value)");
}

#[test]
fn properties_of_one_name_keep_their_own_values() {
    let property = |name: &str, before: i64, after: i64| {
        json!({ "name": name, "before": { "type": "int", "v": before },
            "after": { "type": "int", "v": after } })
    };
    let change = json!({ "kind": "modified", "typeName": "Pin", "id": "", "properties": [
        property("Length", 1, 2), property("Größe", 3, 4), property("Length", 5, 6)] });
    let text = "  modified Pin  [1]\n    Length: 1 mm -> 2 mm\n    : 3 mm -> 4 mm\n    \
                Length: 5 mm -> 6 mm\n";
    let item = super::describe(&change, &mut text.lines(), 1);
    assert_eq!(item["properties"][0]["after"], "2 mm");
    assert_eq!(item["properties"][1]["after"], "4 (KiCad's internal value)");
    assert_eq!(item["properties"][2]["after"], "6 mm");
}
