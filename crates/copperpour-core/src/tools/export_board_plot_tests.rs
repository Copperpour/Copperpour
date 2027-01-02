//! Served refusals of `export_pdf` and `export_svg` (#1776), which
//! `render_board_png` shares, and of every export's `layers` (#1831).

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

const BOARD: &[u8] = include_bytes!("../../tests/fixtures/add_layer_kicad10.kicad_pcb");
const NEW_PROJECT_BOARD: &[u8] =
    include_bytes!("../../tests/fixtures/new_project_kicad10.kicad_pcb");
const PREVIOUS: &[u8] = b"previous export";
const TOOLS: [(&str, &str); 2] = [("export_pdf", "pdf"), ("export_svg", "svg")];
const PLOTS: [(&str, &str); 3] = [TOOLS[0], TOOLS[1], ("render_board_png", "png")];

struct Case {
    dir: tempfile::TempDir,
    tool: &'static str,
    extension: &'static str,
    board: PathBuf,
    output: PathBuf,
}

impl Case {
    fn new((tool, extension): (&'static str, &'static str)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let output = dir.path().join(format!("board.{extension}"));
        fs::write(&board, BOARD).unwrap();
        fs::write(&output, PREVIOUS).unwrap();
        Self {
            dir,
            tool,
            extension,
            board,
            output,
        }
    }

    /// A kicad-cli that writes a partial file at `--output`, prints
    /// `diagnostic` and exits with `code`.
    fn cli(&self, code: i32, diagnostic: &str) -> PathBuf {
        write_script(
            self.dir.path(),
            &format!("fake-kicad-cli-{code}"),
            &format!(
                "#!/bin/sh\n: > \"$(dirname \"$0\")/ran\"\nprintf 'plotted' > \"$5\"\nprintf '%s\\n' '{diagnostic}' >&2\nexit {code}\n"
            ),
            &format!(
                "@echo off\r\ntype nul > \"%~dp0ran\"\r\necho plotted>\"%~5\"\r\necho {diagnostic} 1>&2\r\nexit /b {code}\r\n"
            ),
        )
    }

    fn ran(&self) -> bool {
        self.dir.path().join("ran").exists()
    }

    fn args(&self) -> Value {
        json!({"board": self.board, "output": self.output})
    }

    /// `self.args()` with `field` replaced.
    fn args_with(&self, field: &str, value: impl Into<Value>) -> Value {
        let mut args = self.args();
        args[field] = value.into();
        args
    }

    fn assert_preserved(&self) {
        assert_eq!(fs::read(&self.board).unwrap(), BOARD);
        assert_eq!(fs::read(&self.output).unwrap(), PREVIOUS);
        let staging = fs::read_dir(self.dir.path())
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(".copperpour-export-")
            })
            .count();
        assert_eq!(staging, 0);
    }

    async fn served(
        &self,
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
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            served_call(&handler, self.tool, args),
        )
        .await
        .expect("tools/call completed");
        assert_eq!(result.is_error, expect_error, "{}: {result:?}", self.tool);
        assert_eq!(sent.load(Ordering::SeqCst), 0);
        (result_json(&result), reporter.list_pending())
    }

    async fn refusal(&self, cli: &Path, args: Value, kind: &str, diagnostic: &str) -> Value {
        let (body, captured) = self.served(cli, args, true).await;
        assert_eq!(body["error"]["kind"], kind, "{}: {body}", self.tool);
        assert!(
            body["message"].as_str().unwrap().contains(diagnostic),
            "{}: {body}",
            self.tool
        );
        assert!(captured.is_empty(), "{captured:?}");
        self.assert_preserved();
        body
    }

    async fn reported(&self, cli: &Path, args: Value, diagnostic: &str) {
        let (body, captured) = self.served(cli, args, true).await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert!(
            body["message"].as_str().unwrap().contains(diagnostic),
            "{body}"
        );
        assert_eq!(captured.len(), 1, "{captured:?}");
        assert_eq!(captured[0].count, 1);
        assert_eq!(captured[0].payload.tool.as_deref(), Some(self.tool));
        assert_eq!(
            captured[0].payload.error_kind.as_deref(),
            Some("handler_error")
        );
        self.assert_preserved();
    }
}

#[tokio::test]
async fn an_unusable_board_path_is_refused_before_cli() {
    for tool in PLOTS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        let new_dir = case.dir.path().join("new");
        for layers in [json!([]), json!(["F.Cu"])] {
            let args = |board: Value| {
                json!({
                    "board": board,
                    "output": new_dir.join("plot"),
                    "layers": layers,
                })
            };
            let missing = case.dir.path().join("missing.kicad_pcb");
            let body = case
                .refusal(
                    &cli,
                    args(json!(missing)),
                    "file_not_found",
                    "Board not found",
                )
                .await;
            assert_eq!(body["error"]["path"], json!(missing));
            for (board, diagnostic) in [
                (json!(""), "must name a board file"),
                (json!(case.dir.path()), "must name a regular file"),
                (json!("bad\0name.kicad_pcb"), "cannot open"),
            ] {
                let body = case
                    .refusal(&cli, args(board), "invalid_argument", diagnostic)
                    .await;
                assert_eq!(body["error"]["field"], "board");
            }
        }
        assert!(!case.ran());
        assert!(!new_dir.exists());
    }
}

#[tokio::test]
async fn a_board_the_default_layers_cannot_be_read_from_is_malformed() {
    for tool in PLOTS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        let bad = case.dir.path().join("bad.kicad_pcb");
        for (content, diagnostic) in [
            (&b"(kicad_pcb (version 20260206"[..], "Parse error"),
            (&b"(kicad_pcb (layers))"[..], "(layers) table is empty"),
            (
                &b"(kicad_sch (version 20260306))"[..],
                "not a (kicad_pcb ...)",
            ),
            (&b"(kicad_pcb \xff)"[..], "UTF-8"),
        ] {
            fs::write(&bad, content).unwrap();
            let body = case
                .refusal(
                    &cli,
                    case.args_with("board", json!(bad)),
                    "malformed_file",
                    diagnostic,
                )
                .await;
            assert_eq!(body["error"]["path"], json!(bad));
            assert_eq!(fs::read(&bad).unwrap(), content);
        }
        assert!(!case.ran());
    }
}

/// `export_gerber` resolves its layers with the same code.
#[tokio::test]
async fn export_gerber_refuses_an_unusable_board_before_cli() {
    let case = Case::new(("export_gerber", "gbr"));
    let cli = case.cli(3, "Failed to load board");
    let output_dir = case.dir.path().join("gerbers");
    let missing = case.dir.path().join("missing.kicad_pcb");
    let bad = case.dir.path().join("bad.kicad_pcb");
    fs::write(&bad, b"(kicad_pcb").unwrap();
    for (board, kind, diagnostic) in [
        (&missing, "file_not_found", "Board not found"),
        (&bad, "malformed_file", "Cannot read board"),
    ] {
        let args = json!({"board": board, "output_dir": output_dir});
        let body = case.refusal(&cli, args, kind, diagnostic).await;
        assert_eq!(body["error"]["path"], json!(board));
    }
    assert!(!case.ran());
    assert!(!output_dir.exists());
}

/// KiCad 10 writes this board for a new project and plots it.
#[tokio::test]
async fn the_board_of_a_new_project_is_plotted_with_the_default_layers() {
    for tool in TOOLS {
        let case = Case::new(tool);
        fs::write(&case.board, NEW_PROJECT_BOARD).unwrap();
        let cli = case.cli(0, "Done");
        let (body, _) = case.served(&cli, case.args(), false).await;
        assert_eq!(
            body["layers"],
            json!(["F.Cu", "F.Mask", "F.SilkS", "Edge.Cuts"]),
            "{body}"
        );
    }
}

/// A name no file can have, on this system.
fn impossible_name() -> String {
    if cfg!(windows) {
        "a?b".to_owned()
    } else {
        "a".repeat(300)
    }
}

#[tokio::test]
async fn a_file_name_the_system_refuses_is_an_argument_refusal() {
    for tool in PLOTS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        for (field, diagnostic) in [
            ("board", "Choose a shorter, valid filename"),
            ("output", "cannot prepare the output directory"),
        ] {
            let path = case.dir.path().join(impossible_name());
            let args = case.args_with(field, json!(path));
            let body = case
                .refusal(&cli, args, "invalid_argument", diagnostic)
                .await;
            assert_eq!(body["error"]["field"], field);
        }
        assert!(!case.ran());
    }
}

#[tokio::test]
async fn an_unusable_output_path_is_refused_before_cli() {
    for tool in PLOTS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        let trailing = case.dir.path().join("trailing");
        for (output, diagnostic) in [
            (json!(""), format!("must name a {}", tool.1.to_uppercase())),
            (json!("bad\0name"), "must not contain NUL".to_owned()),
            (
                json!(case.dir.path()),
                format!("Pass a file path such as <directory>/<name>.{}", tool.1),
            ),
            (
                json!(format!("{}/", trailing.display())),
                "must name a file, not a directory".to_owned(),
            ),
            (
                json!(case.output.join("plot")),
                "cannot prepare the output directory".to_owned(),
            ),
            (
                json!(case.output.join("nested/plot")),
                "cannot prepare the output directory".to_owned(),
            ),
        ] {
            let args = case.args_with("output", output);
            let body = case
                .refusal(&cli, args, "invalid_argument", &diagnostic)
                .await;
            assert_eq!(body["error"]["field"], "output");
        }
        assert!(!case.ran());
        assert!(!trailing.exists());
    }
}

/// It puts its page together from several plots, so a missing one is its own to report.
#[tokio::test]
async fn an_interactive_bom_without_kicads_plots_is_reported() {
    let case = Case::new(("export_interactive_bom", "html"));
    let cli = case.cli(0, "Done");
    case.reported(&cli, case.args(), "did not plot").await;
    assert!(case.ran());
}

/// The board has F.Cu, In1.Cu, In2.Cu and B.Cu. The other names are
/// refused, which KiCad does not do (#1831).
#[tokio::test]
async fn an_unknown_or_missing_layer_is_refused_before_cli() {
    for tool in [
        PLOTS[0],
        PLOTS[1],
        PLOTS[2],
        ("export_gerber", "gbr"),
        ("export_dxf", "dxf"),
    ] {
        let case = Case::new(tool);
        let cli = case.cli(0, "Done");
        let output_dir = case.dir.path().join("new");
        let args = |layers: Value| {
            json!({
                "board": case.board,
                "output": case.output,
                "output_dir": output_dir,
                "layers": layers,
            })
        };
        for (layers, diagnostic) in [
            (
                json!(["F.Cu", "F.Silk"]),
                "KiCad knows no layer named 'F.Silk'. Nothing was exported.",
            ),
            (
                json!(["F.Cu", "In20.Cu"]),
                "the board does not have 'In20.Cu'. Nothing was exported.",
            ),
            (
                json!(["Nope", "F.Cu,In20.Cu", "User.45"]),
                "KiCad knows no layer named 'Nope'; the board does not have 'In20.Cu', 'User.45'.",
            ),
        ] {
            let args = args(layers);
            let args = served_args(case.tool, args);
            let body = case
                .refusal(&cli, args, "invalid_argument", diagnostic)
                .await;
            assert_eq!(body["error"]["field"], "layers");
        }

        // A board whose layers cannot be read is refused with a list too.
        let bad = case.dir.path().join("bad.kicad_pcb");
        fs::write(&bad, b"(kicad_pcb").unwrap();
        let mut args = served_args(case.tool, args(json!(["F.Cu"])));
        args["board"] = json!(bad);
        case.refusal(&cli, args, "malformed_file", "Cannot read board")
            .await;
        assert!(!case.ran());
        assert!(!output_dir.exists());
    }
}

/// `args` without the output argument `tool` does not have.
fn served_args(tool: &str, mut args: Value) -> Value {
    let unused = if matches!(tool, "export_pdf" | "export_svg" | "render_board_png") {
        "output_dir"
    } else {
        "output"
    };
    args.as_object_mut().unwrap().remove(unused);
    args
}

#[tokio::test]
async fn export_dxf_needs_a_layer() {
    let case = Case::new(("export_dxf", "dxf"));
    let cli = case.cli(0, "Done");
    let output_dir = case.dir.path().join("new");
    let args = json!({"board": case.board, "output_dir": output_dir, "layers": []});
    let body = case
        .refusal(&cli, args, "invalid_argument", "at least one layer")
        .await;
    assert_eq!(body["error"]["field"], "layers");
    assert!(!case.ran());
    assert!(!output_dir.exists());
}

/// A new project's board has no layer table; KiCad gives it the default one.
#[tokio::test]
async fn explicit_layers_of_a_new_projects_board_are_plotted() {
    for tool in TOOLS {
        let case = Case::new(tool);
        fs::write(&case.board, NEW_PROJECT_BOARD).unwrap();
        let cli = case.cli(0, "Done");
        let layers = json!(["B.Cu", "F.Silkscreen", "*.Mask"]);
        let args = case.args_with("layers", layers.clone());
        let (body, _) = case.served(&cli, args, false).await;
        assert_eq!(body["layers"], layers, "{body}");
    }
}

/// The board has the requested layers, so neither failure is the caller's.
#[tokio::test]
async fn a_plot_that_fails_with_layers_of_the_board_is_reported() {
    for tool in PLOTS {
        let case = Case::new(tool);
        let args = case.args_with("layers", json!(["F.Cu"]));
        let cli = case.cli(1, "Something else");
        case.reported(&cli, args.clone(), "Something else").await;

        let cli = write_script(
            case.dir.path(),
            "fake-kicad-cli-nothing",
            "#!/bin/sh\necho Done.\n",
            "@echo off\r\necho Done.\r\n",
        );
        case.reported(&cli, args, "did not create").await;
    }

    let case = Case::new(("export_dxf", "dxf"));
    let cli = write_script(
        case.dir.path(),
        "fake-kicad-cli-nothing",
        "#!/bin/sh\necho Done.\n",
        "@echo off\r\necho Done.\r\n",
    );
    let output_dir = case.dir.path().join("new");
    let args = json!({"board": case.board, "output_dir": output_dir, "layers": ["F.Cu"]});
    case.reported(&cli, args, "wrote no file for F.Cu").await;
}

#[tokio::test]
async fn cli_failures_are_typed_by_cause_and_the_rest_is_reported() {
    for tool in TOOLS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        let body = case
            .refusal(&cli, case.args(), "malformed_file", "could not load board")
            .await;
        assert_eq!(body["error"]["path"], json!(case.board));
        assert_eq!(
            body["error"]["reason"],
            "kicad-cli exited with 3:\nstderr:\nFailed to load board"
        );

        let cli = case.cli(4, "Failed to create output directory");
        let body = case
            .refusal(
                &cli,
                case.args(),
                "invalid_argument",
                "Failed to create output directory",
            )
            .await;
        assert_eq!(body["error"]["field"], "output");

        let absent = case.dir.path().join("no-such-kicad-cli");
        let body = case
            .refusal(&absent, case.args(), "plan_blocked", "Install KiCad 10")
            .await;
        assert_eq!(body["error"]["operation"], case.tool);

        let cli = case.cli(2, "Unexpected failure");
        case.reported(&cli, case.args(), "Unexpected failure").await;
    }
}

#[tokio::test]
async fn a_successful_plot_replaces_the_previous_file() {
    for tool in TOOLS {
        let case = Case::new(tool);
        let cli = case.cli(0, "Done");
        let (body, captured) = case.served(&cli, case.args(), false).await;
        assert_eq!(body["output"], json!(case.output));
        assert_eq!(
            fs::read_to_string(&case.output).unwrap().trim(),
            "plotted",
            "{}",
            case.extension
        );
        assert!(captured.is_empty());
    }
}

/// A PDF viewer that keeps the previous export open is the usual case.
#[cfg(windows)]
#[tokio::test]
async fn an_output_another_program_holds_is_an_output_refusal() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;

    for tool in TOOLS {
        let case = Case::new(tool);
        let cli = case.cli(0, "Done");
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&case.output)
            .unwrap();
        let body = case
            .refusal(
                &cli,
                case.args(),
                "invalid_argument",
                "Close the program that has the file open",
            )
            .await;
        assert_eq!(body["error"]["field"], "output");
        assert!(case.ran());
        drop(held);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn permissions_on_the_board_and_the_output_directory_are_refusals() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };

    for tool in PLOTS {
        let case = Case::new(tool);
        let cli = case.cli(3, "Failed to load board");
        let board = case.dir.path().join("unreadable.kicad_pcb");
        fs::write(&board, BOARD).unwrap();
        mode(&board, 0o000);
        if fs::File::open(&board).is_err() {
            let args = case.args_with("board", json!(board));
            let body = case
                .refusal(&cli, args, "plan_blocked", "Grant read access")
                .await;
            assert_eq!(body["error"]["operation"], case.tool);
        }

        let readonly = case.dir.path().join("readonly");
        fs::create_dir(&readonly).unwrap();
        mode(&readonly, 0o555);
        if fs::write(readonly.join("probe"), b"").is_err() {
            let args = case.args_with("output", json!(readonly.join("plot")));
            let body = case
                .refusal(
                    &cli,
                    args,
                    "invalid_argument",
                    "Choose an output path in a writable directory",
                )
                .await;
            assert_eq!(body["error"]["field"], "output");
        }
        mode(&readonly, 0o755);
        assert!(!case.ran());
    }
}
