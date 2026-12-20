use crate::issue_reporting::PendingReport;
use crate::mcp::handler::McpHandler;
use crate::test_support::{isolated_issue_reporter, served_call};
use crate::tools::ServerConfig;
use crate::tools::cli::test_support::{schematic_only_cli, write_script};
use copperpour_tool_api::test_support::result_json;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

const SCHEMATIC: &[u8] = include_bytes!("../../tests/fixtures/single_pin_nets.kicad_sch");
const PREVIOUS_PDF: &[u8] = b"previous export";
const TOOL: &str = "export_schematic_pdf";

struct Case {
    dir: tempfile::TempDir,
    schematic: PathBuf,
    output: PathBuf,
}

impl Case {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("sheet.kicad_sch");
        let output = dir.path().join("sheet.pdf");
        fs::write(&schematic, SCHEMATIC).unwrap();
        fs::write(&output, PREVIOUS_PDF).unwrap();
        Self {
            dir,
            schematic,
            output,
        }
    }

    fn cli(&self, code: i32, diagnostic: &str) -> PathBuf {
        write_script(
            self.dir.path(),
            &format!("fake-kicad-cli-{code}"),
            &format!(
                "#!/bin/sh\n: > \"$(dirname \"$0\")/ran\"\n# Mock a partial staged artifact.\nprintf 'partial' > \"$5\"\nprintf '%s\\n' '{diagnostic}' >&2\nexit {code}\n"
            ),
            &format!(
                "@echo off\r\ntype nul > \"%~dp0ran\"\r\necho partial>\"%~5\"\r\necho {diagnostic} 1>&2\r\nexit /b {code}\r\n"
            ),
        )
    }

    fn assert_preserved(&self) {
        assert_eq!(fs::read(&self.schematic).unwrap(), SCHEMATIC);
        assert_eq!(fs::read(&self.output).unwrap(), PREVIOUS_PDF);
    }
}

async fn served(cli: &Path, args: Value, expect_error: bool) -> (Value, Vec<PendingReport>) {
    let handler = McpHandler::new(ServerConfig {
        kicad_cli: cli.display().to_string(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = isolated_issue_reporter(&handler);
    let result = tokio::time::timeout(Duration::from_secs(10), served_call(&handler, TOOL, args))
        .await
        .expect("tools/call completed");
    assert_eq!(result.is_error, expect_error, "{result:?}");
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    (result_json(&result), reporter.list_pending())
}

async fn refusal(
    cli: &Path,
    schematic: impl Into<Value>,
    output: impl Into<Value>,
    kind: &str,
    diagnostic: &str,
) -> Value {
    let (body, captured) = served(
        cli,
        json!({"schematic": schematic.into(), "output": output.into()}),
        true,
    )
    .await;
    assert_eq!(body["error"]["kind"], kind, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains(diagnostic),
        "{body}"
    );
    assert_eq!(captured.len(), 0, "{captured:?}");
    body
}

#[tokio::test]
async fn missing_schematic_precedes_cli_and_directory_creation() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let parent = case.dir.path().join("new");
    for missing in [
        case.dir.path().join("missing.kicad_sch"),
        case.schematic.join("child.kicad_sch"),
    ] {
        let body = refusal(
            &cli,
            json!(missing),
            json!(parent.join("sheet.pdf")),
            "file_not_found",
            "Schematic not found",
        )
        .await;
        assert_eq!(body["error"]["path"], missing.display().to_string());
        assert_eq!(
            body["error"]["absolute_path"],
            missing.display().to_string()
        );
    }
    assert!(!case.dir.path().join("ran").exists());
    assert!(!parent.exists());
    case.assert_preserved();
}

#[tokio::test]
async fn invalid_schematic_paths_are_not_malformed_files() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let inputs = [
        ("".to_owned(), "must name a schematic file"),
        (
            case.dir.path().display().to_string(),
            "must name a regular file",
        ),
        ("invalid\0name.kicad_sch".to_owned(), "cannot open"),
    ];
    for (input, diagnostic) in inputs {
        let body = refusal(
            &cli,
            input,
            json!(case.output),
            "invalid_argument",
            diagnostic,
        )
        .await;
        assert_eq!(body["error"]["field"], "schematic");
    }
    assert!(!case.dir.path().join("ran").exists());
    case.assert_preserved();
}

#[cfg(unix)]
#[tokio::test]
async fn permission_denied_reading_schematic_blocks_export() {
    use std::os::unix::fs::PermissionsExt;

    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let old = fs::metadata(&case.schematic).unwrap().permissions();
    fs::set_permissions(&case.schematic, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&case.schematic).is_err() {
        let body = refusal(
            &cli,
            json!(case.schematic),
            json!(case.output),
            "plan_blocked",
            "Grant read access",
        )
        .await;
        assert_eq!(body["error"]["operation"], TOOL);
    }
    fs::set_permissions(&case.schematic, old).unwrap();
    assert!(!case.dir.path().join("ran").exists());
    case.assert_preserved();
}

#[tokio::test]
async fn invalid_output_paths_refuse_before_cli() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let trailing = case.dir.path().join("trailing");
    let inputs = [
        (
            case.dir.path().display().to_string(),
            "must name a file, not a directory",
        ),
        (
            format!("{}/", trailing.display()),
            "must name a file, not a directory",
        ),
        (
            format!("{}\\", trailing.display()),
            "must name a file, not a directory",
        ),
        ("".to_owned(), "must name a PDF file"),
        ("invalid\0name.pdf".to_owned(), "must not contain NUL"),
    ];
    for (output, diagnostic) in inputs {
        let body = refusal(
            &cli,
            json!(case.schematic),
            output,
            "invalid_argument",
            diagnostic,
        )
        .await;
        assert_eq!(body["error"]["field"], "output");
    }
    assert!(!case.dir.path().join("ran").exists());
    assert!(!trailing.exists());
    case.assert_preserved();
}

#[tokio::test]
async fn blocked_output_directory_refuses_before_cli() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    for output in [
        case.output.join("other.pdf"),
        case.output.join("nested/other.pdf"),
    ] {
        let body = refusal(
            &cli,
            json!(case.schematic),
            json!(output),
            "invalid_argument",
            "cannot prepare the output directory",
        )
        .await;
        assert_eq!(body["error"]["field"], "output");
        assert!(!output.exists());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let readonly = case.dir.path().join("readonly");
        fs::create_dir(&readonly).unwrap();
        fs::set_permissions(&readonly, fs::Permissions::from_mode(0o555)).unwrap();
        let output = readonly.join("other.pdf");
        if fs::write(&output, b"").is_err() {
            let body = refusal(
                &cli,
                json!(case.schematic),
                json!(output),
                "invalid_argument",
                "cannot prepare the output directory",
            )
            .await;
            assert_eq!(body["error"]["field"], "output");
            assert!(!output.exists());
        }
        fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(!case.dir.path().join("ran").exists());
    case.assert_preserved();
}

#[cfg(target_os = "linux")]
fn mounted_with_option(path: &str, filesystem: &str, option: &str) -> bool {
    fs::read_to_string("/proc/self/mounts").is_ok_and(|mounts| {
        mounts.lines().any(|line| {
            let mut fields = line.split_whitespace().skip(1);
            fields.next() == Some(path)
                && fields.next() == Some(filesystem)
                && fields
                    .next()
                    .is_some_and(|options| options.split(',').any(|value| value == option))
        })
    })
}

#[cfg(target_os = "linux")]
async fn assert_uncreatable_output_refused(case: &Case, output: &Path, cause: &str) {
    let cli = case.cli(3, "Failed to load schematic");
    let body = refusal(
        &cli,
        json!(case.schematic),
        json!(output),
        "invalid_argument",
        "Choose an output path in a writable directory.",
    )
    .await;
    assert_eq!(body["error"]["field"], "output", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains(output.to_str().unwrap()), "{body}");
    assert!(reason.contains(cause), "{body}");
    assert!(!case.dir.path().join("ran").exists());
    assert!(!output.exists());
    case.assert_preserved();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_missing_output_directory_on_procfs_is_an_output_refusal() {
    if !mounted_with_option("/proc", "proc", "rw") {
        eprintln!("Writable procfs is unavailable; cannot exercise the native refusal");
        return;
    }

    let case = Case::new();
    let parent = Path::new("/proc").join(format!("copperpour-{}", uuid::Uuid::new_v4()));
    let native_error = fs::create_dir(&parent).unwrap_err();
    assert_eq!(native_error.kind(), std::io::ErrorKind::NotFound);
    assert_uncreatable_output_refused(&case, &parent.join("sheet.pdf"), &native_error.to_string())
        .await;
    assert!(!parent.exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_read_only_filesystem_is_an_output_refusal() {
    if !mounted_with_option("/sys", "sysfs", "ro") {
        eprintln!("Read-only sysfs is unavailable; cannot exercise the native refusal");
        return;
    }

    let case = Case::new();
    let parent = Path::new("/sys").join(format!("copperpour-{}", uuid::Uuid::new_v4()));
    let native_error = fs::create_dir(&parent).unwrap_err();
    assert_eq!(native_error.kind(), std::io::ErrorKind::ReadOnlyFilesystem);
    let cause = native_error.to_string();
    assert_uncreatable_output_refused(&case, &parent.join("sheet.pdf"), &cause).await;
    assert_uncreatable_output_refused(&case, &parent.with_extension("pdf"), &cause).await;
    assert!(!parent.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn output_symlink_loop_stays_reportable_with_the_os_diagnostic() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let loop_path = case.dir.path().join("loop");
    std::os::unix::fs::symlink("loop", &loop_path).unwrap();
    // Traversing the loop to create its child exercises mkdir's traversal error.
    let parent = loop_path.join("child");
    let output = parent.join("sheet.pdf");
    let native_cause = fs::create_dir(&parent).unwrap_err().to_string();
    let entries_before = fs::read_dir(case.dir.path()).unwrap().count();

    let (body, captured) = served(
        &cli,
        json!({"schematic": case.schematic, "output": output}),
        true,
    )
    .await;

    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let expected_reason = format!(
        "cannot prepare the output directory for {}: {native_cause}",
        output.display()
    );
    assert_eq!(body["error"]["reason"], expected_reason, "{body}");
    assert_eq!(
        body["message"],
        format!("Tool error: {expected_reason}"),
        "{body}"
    );
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].count, 1);
    assert_eq!(
        captured[0].payload.error_kind.as_deref(),
        Some("handler_error")
    );
    let report = serde_json::to_string(&captured[0]).unwrap();
    assert!(!report.contains(&native_cause), "{report}");
    assert!(
        !report.contains(case.dir.path().to_str().unwrap()),
        "{report}"
    );
    assert_eq!(
        fs::read_dir(case.dir.path()).unwrap().count(),
        entries_before
    );
    assert_eq!(fs::read_link(&loop_path).unwrap(), Path::new("loop"));
    assert!(!case.dir.path().join("ran").exists());
    case.assert_preserved();
}

#[tokio::test]
async fn missing_cli_blocks_export_but_other_spawn_failures_stay_reported() {
    let case = Case::new();
    let absent = case.dir.path().join("no-such-kicad-cli");
    let body = refusal(
        &absent,
        json!(case.schematic),
        json!(case.output),
        "plan_blocked",
        "Install KiCad 10",
    )
    .await;
    assert_eq!(body["error"]["operation"], TOOL);
    assert!(
        body["error"]["reasons"][0]
            .as_str()
            .unwrap()
            .contains(absent.to_str().unwrap())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let not_executable = case.cli(3, "Failed to load schematic");
        fs::set_permissions(&not_executable, fs::Permissions::from_mode(0o644)).unwrap();
        let args = json!({"schematic": case.schematic, "output": case.output});
        let (body, captured) = served(&not_executable, args, true).await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Failed to spawn kicad-cli")
        );
        assert_eq!(captured.len(), 1);
        assert!(!case.dir.path().join("ran").exists());
    }
    case.assert_preserved();
}

#[tokio::test]
async fn cli_exit_refusals_do_not_replace_the_pdf_or_capture_reports() {
    let case = Case::new();
    let cli = case.cli(3, "Failed to load schematic");
    let body = refusal(
        &cli,
        json!(case.schematic),
        json!(case.output),
        "malformed_file",
        "could not load schematic",
    )
    .await;
    assert_eq!(body["error"]["path"], case.schematic.display().to_string());
    assert_eq!(
        body["error"]["reason"],
        "kicad-cli exited with 3:\nstderr:\nFailed to load schematic"
    );
    case.assert_preserved();

    let cli = case.cli(4, "Failed to create output directory");
    let body = refusal(
        &cli,
        json!(case.schematic),
        json!(case.output),
        "invalid_argument",
        "Failed to create output directory",
    )
    .await;
    assert_eq!(body["error"]["field"], "output");
    case.assert_preserved();

    let args = json!({"schematic": case.schematic, "output": case.output});
    let cli = case.cli(2, "Unexpected failure");
    let (body, captured) = served(&cli, args.clone(), true).await;
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Unexpected failure")
    );
    assert_eq!(captured.len(), 1, "{captured:?}");
    assert_eq!(captured[0].count, 1);
    assert_eq!(captured[0].payload.tool.as_deref(), Some(TOOL));
    assert_eq!(
        captured[0].payload.error_kind.as_deref(),
        Some("handler_error")
    );
    case.assert_preserved();

    let cli = schematic_only_cli(case.dir.path());
    let (body, captured) = served(&cli, args, false).await;
    assert_eq!(body["exported"], case.output.display().to_string());
    assert_eq!(fs::read_to_string(&case.output).unwrap().trim(), "PDF-test");
    assert_eq!(fs::read(&case.schematic).unwrap(), SCHEMATIC);
    assert!(captured.is_empty());
}
