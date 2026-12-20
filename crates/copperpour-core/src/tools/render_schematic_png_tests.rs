use crate::issue_reporting::PendingReport;
use crate::mcp::handler::McpHandler;
use crate::test_support::{isolated_issue_reporter, served_call};
use crate::tools::ServerConfig;
use crate::tools::cli::test_support::write_script;
use copperpour_tool_api::test_support::result_json;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

const SCHEMATIC: &[u8] = include_bytes!("../../tests/fixtures/single_pin_nets.kicad_sch");
const SVG: &[u8] = include_bytes!("../../tests/fixtures/text_overlap_kicad10.svg");
const PREVIOUS_PNG: &[u8] = b"previous render";
const TOOL: &str = "render_schematic_png";

struct Case {
    dir: tempfile::TempDir,
    schematic: PathBuf,
    output: PathBuf,
}

impl Case {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("sheet.kicad_sch");
        let output = dir.path().join("sheet.png");
        fs::write(&schematic, SCHEMATIC).unwrap();
        fs::write(&output, PREVIOUS_PNG).unwrap();
        Self {
            dir,
            schematic,
            output,
        }
    }

    fn failing_cli(&self, code: i32, diagnostic: &str) -> PathBuf {
        write_script(
            self.dir.path(),
            &format!("fake-kicad-cli-{code}"),
            &format!("#!/bin/sh\nprintf '%s\\n' '{diagnostic}' >&2\nexit {code}\n"),
            &format!("@echo off\r\necho {diagnostic} 1>&2\r\nexit /b {code}\r\n"),
        )
    }

    /// Exports a recorded kicad-cli SVG as `<--output dir>/<stem>.svg`.
    fn svg_cli(&self) -> PathBuf {
        fs::write(self.dir.path().join("recorded.svg"), SVG).unwrap();
        write_script(
            self.dir.path(),
            "fake-kicad-cli-svg",
            "#!/bin/sh\ncp \"$(dirname \"$0\")/recorded.svg\" \"$5/$(basename \"$6\" .kicad_sch).svg\"\n",
            "@echo off\r\ncopy /y \"%~dp0recorded.svg\" \"%~5\\%~n6.svg\" >nul\r\n",
        )
    }

    fn assert_preserved(&self) {
        assert_eq!(fs::read(&self.schematic).unwrap(), SCHEMATIC);
        assert_eq!(fs::read(&self.output).unwrap(), PREVIOUS_PNG);
    }
}

async fn served(cli: &Path, args: Value, expect_error: bool) -> (Value, Vec<PendingReport>) {
    served_tool(TOOL, cli, args, expect_error).await
}

async fn served_tool(
    tool: &str,
    cli: &Path,
    args: Value,
    expect_error: bool,
) -> (Value, Vec<PendingReport>) {
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: cli.display().to_string(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = isolated_issue_reporter(&handler);
    let result = tokio::time::timeout(Duration::from_secs(10), served_call(&handler, tool, args))
        .await
        .expect("tools/call completed");
    assert_eq!(result.is_error, expect_error, "{result:?}");
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    (result_json(&result), reporter.list_pending())
}

async fn refusal(cli: &Path, args: Value, kind: &str, diagnostic: &str) -> Value {
    tool_refusal(TOOL, cli, args, kind, diagnostic).await
}

async fn tool_refusal(tool: &str, cli: &Path, args: Value, kind: &str, diagnostic: &str) -> Value {
    let (body, captured) = served_tool(tool, cli, args, true).await;
    assert_eq!(body["error"]["kind"], kind, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains(diagnostic),
        "{body}"
    );
    assert_eq!(captured.len(), 0, "{captured:?}");
    body
}

// A kicad-cli that cannot be started refuses as `plan_blocked`, so each other
// kind here shows its check ran before the CLI.
#[tokio::test]
async fn schematic_and_output_are_checked_before_cli() {
    let case = Case::new();
    let absent = case.dir.path().join("no-such-kicad-cli");
    let missing = case.dir.path().join("missing.kicad_sch");
    let body = refusal(
        &absent,
        json!({"schematic": missing, "output": case.output}),
        "file_not_found",
        "Schematic not found",
    )
    .await;
    assert_eq!(body["error"]["path"], json!(missing));
    let body = refusal(
        &absent,
        json!({"schematic": case.dir.path(), "output": case.output}),
        "invalid_argument",
        "must name a regular file",
    )
    .await;
    assert_eq!(body["error"]["field"], "schematic");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let body = refusal(
            &absent,
            json!({"schematic": case.dir.path().join("a".repeat(300)), "output": case.output}),
            "invalid_argument",
            "Choose a shorter",
        )
        .await;
        assert_eq!(body["error"]["field"], "schematic");

        let unreadable = case.dir.path().join("unreadable.kicad_sch");
        fs::write(&unreadable, SCHEMATIC).unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        if fs::File::open(&unreadable).is_err() {
            let body = refusal(
                &absent,
                json!({"schematic": unreadable, "output": case.output}),
                "plan_blocked",
                "Grant read access",
            )
            .await;
            assert_eq!(body["error"]["operation"], TOOL);
        }
    }
    for output in [
        json!(""),
        json!(case.dir.path()),
        json!(case.dir.path().join("new/")),
        json!("bad\0name.png"),
    ] {
        let body = refusal(
            &absent,
            json!({"schematic": case.schematic, "output": output}),
            "invalid_argument",
            "must name a PNG file",
        )
        .await;
        assert_eq!(body["error"]["field"], "output");
    }
    assert!(!case.dir.path().join("new").exists());
    case.assert_preserved();
}

#[tokio::test]
async fn cli_refusals_write_no_png_and_capture_no_report() {
    let case = Case::new();
    let args = json!({"schematic": case.schematic, "output": case.output});
    let absent = case.dir.path().join("no-such-kicad-cli");
    let body = refusal(&absent, args.clone(), "plan_blocked", "Install KiCad 10").await;
    assert_eq!(body["error"]["operation"], TOOL);
    assert!(
        body["error"]["reasons"][0]
            .as_str()
            .unwrap()
            .contains(absent.to_str().unwrap())
    );

    let cli = case.failing_cli(3, "Failed to load schematic");
    let body = refusal(
        &cli,
        args.clone(),
        "malformed_file",
        "could not load schematic",
    )
    .await;
    assert_eq!(body["error"]["path"], case.schematic.display().to_string());
    assert_eq!(
        body["error"]["reason"],
        "kicad-cli exited with 3:\nstderr:\nFailed to load schematic"
    );

    let cli = case.failing_cli(2, "Unexpected failure");
    let (body, captured) = served(&cli, args, true).await;
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Unexpected failure")
    );
    assert_eq!(captured.len(), 1, "{captured:?}");
    assert_eq!(captured[0].payload.tool.as_deref(), Some(TOOL));
    case.assert_preserved();
}

#[tokio::test]
async fn an_output_that_cannot_be_written_is_an_output_refusal() {
    let case = Case::new();
    let cli = case.svg_cli();
    // The output's parent is the schematic, a file.
    let blocked = case.schematic.join("sheet.png");
    let body = refusal(
        &cli,
        json!({"schematic": case.schematic, "output": blocked, "width_px": 128}),
        "invalid_argument",
        "Choose an output path in a writable directory",
    )
    .await;
    assert_eq!(body["error"]["field"], "output");
    case.assert_preserved();

    // Any other write failure is not the caller's to fix, and stays reportable.
    #[cfg(target_os = "linux")]
    {
        let (body, captured) = served(
            &cli,
            json!({"schematic": case.schematic, "output": "/dev/full", "width_px": 128}),
            true,
        )
        .await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(captured.len(), 1, "{captured:?}");
        assert_eq!(captured[0].payload.tool.as_deref(), Some(TOOL));
        case.assert_preserved();
    }

    // With no `output`, the PNG goes beside the schematic.
    let (body, captured) = served(
        &cli,
        json!({"schematic": case.schematic, "width_px": 128}),
        false,
    )
    .await;
    assert_eq!(body["rendered"], case.output.display().to_string());
    assert!(fs::read(&case.output).unwrap().starts_with(b"\x89PNG"));
    assert!(captured.is_empty(), "{captured:?}");
}

// The two baseline tools render through the same path as `render_schematic_png`.
#[tokio::test]
async fn baseline_tools_refuse_a_missing_cli_and_an_unloadable_schematic() {
    let case = Case::new();
    let set = json!({"schematic": case.schematic, "width_px": 128});
    let (_, captured) = served_tool("set_visual_baseline", &case.svg_cli(), set, false).await;
    assert!(captured.is_empty(), "{captured:?}");
    let baselines = case.dir.path().join(".copperpour").join("baselines");
    let stored = || ["sheet.png", "sheet.json"].map(|name| fs::read(baselines.join(name)).unwrap());
    let before = stored();

    let args = json!({"schematic": case.schematic});
    let absent = case.dir.path().join("no-such-kicad-cli");
    let failing = case.failing_cli(3, "Failed to load schematic");
    for tool in ["set_visual_baseline", "compare_visual_baseline"] {
        let body = tool_refusal(
            tool,
            &absent,
            args.clone(),
            "plan_blocked",
            "Install KiCad 10",
        )
        .await;
        assert_eq!(body["error"]["operation"], tool, "{body}");
        let body = tool_refusal(
            tool,
            &failing,
            args.clone(),
            "malformed_file",
            "could not load schematic",
        )
        .await;
        assert_eq!(body["error"]["path"], case.schematic.display().to_string());
    }
    assert_eq!(stored(), before);
    case.assert_preserved();
}
