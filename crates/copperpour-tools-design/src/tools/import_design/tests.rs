use super::*;
use crate::tools::ServerConfig;
use crate::tools::cli::test_support::write_script;
use copperpour_tool_api::test_support::{ok_json, result_json, served_call};

/// A folder with two source files and a fake kicad-cli that answers `version`
/// with `$version`, notes each call and its settings folder, and writes what
/// KiCad does, which includes failing on a second sheet inside the source's
/// folder. `failing` runs first.
struct Setup {
    dir: tempfile::TempDir,
    cli: PathBuf,
}

impl Setup {
    fn new(version: &str, failing: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for file in ["amp.brd", "amp.sch"] {
            std::fs::write(dir.path().join(file), file).unwrap();
        }
        std::fs::create_dir(dir.path().join("out")).unwrap();
        let script = format!(
            r##"#!/bin/sh
echo "$*" >> "$0.calls"
[ "$1" = version ] && {{ echo why >&2; echo {version}; [ {version} != broken ]; exit; }}
echo "$KICAD_CONFIG_HOME" >> "$0.settings"
{failing}
if [ "$1" = import ]; then
  echo project > "$3"; echo board > "${{3%.kicad_pro}}.kicad_pcb"
  echo sheet > "${{3%.kicad_pro}}.kicad_sch"; echo sheet > "${{3%/*}}/second.kicad_sch"
  mkdir "${{3%/*}}/amp.pretty"; echo pad > "${{3%/*}}/amp.pretty/R.kicad_mod"
else
  case "$1 $8" in "sch ${{9%/*}}/"*) echo "Directory couldn't be created" >&2; exit 2;; esac
  echo "{{\"warnings\": [\"$1 part skipped\"]}}" > "$6"; echo "${{BOARD-$1}}" > "$8"
  [ "$1" = pcb ] || echo library > "${{8%/*}}/report-run.kicad_sym"
fi
"##
        );
        let cli = write_script(dir.path(), "kicad-cli", &script, "");
        Self { dir, cli }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    async fn import(&self, args: Value) -> CallToolResult {
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: self.cli.display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        served_call(&handler, TOOL, args).await
    }

    /// The kicad-cli calls after `version`, without the paths.
    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.path("kicad-cli.calls")).unwrap_or_default();
        let words = |line: &str| -> Vec<String> {
            let last = |word: &str| word.rsplit('/').next().unwrap().to_owned();
            line.split(' ').map(last).collect()
        };
        calls
            .lines()
            .filter(|line| *line != "version")
            .map(|line| words(line).join(" "))
            .collect()
    }

    /// What is in the folder that holds `output_dir`.
    fn written(&self) -> Vec<String> {
        let names = std::fs::read_dir(self.path("out")).unwrap();
        names
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

const BOARD_REPORT: &str =
    "pcb import --report-format json --report-file report.json --output amp2.kicad_pcb";
const SCHEMATIC_REPORT: &str =
    "sch import --report-format json --report-file report.json --output amp2.kicad_sch";

#[tokio::test]
async fn kicad_11_writes_one_project_and_returns_both_reports() {
    let setup = Setup::new("11.0.0", "");
    let result = setup
        .import(json!({
            "board_file": setup.path("amp.brd"),
            "schematic_file": setup.path("amp.sch"),
            "output_dir": setup.path("out/amp2"),
        }))
        .await;
    let body = ok_json(&result);
    assert_eq!(body["project"], setup.path("out/amp2/amp2.kicad_pro"));
    assert_eq!(body["schematic"], setup.path("out/amp2/amp2.kicad_sch"));
    assert_eq!(
        body["boards"],
        json!([setup.path("out/amp2/amp2.kicad_pcb")])
    );
    assert_eq!(
        body["files"],
        json!([
            "amp.pretty",
            "amp2.kicad_pcb",
            "amp2.kicad_pro",
            "amp2.kicad_sch",
            "second.kicad_sch"
        ])
    );
    assert_eq!(
        body["reports"],
        json!({
            "board": { "warnings": ["pcb part skipped"] },
            "schematic": { "warnings": ["sch part skipped"] },
        })
    );
    let notes = body["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].as_str().unwrap().contains("run_drc"));

    // From `import`, not from the conversions made for the reports.
    let board = std::fs::read_to_string(setup.path("out/amp2/amp2.kicad_pcb")).unwrap();
    assert_eq!(board, "board\n");
    assert!(Path::new(&setup.path("out/amp2/amp.pretty/R.kicad_mod")).exists());
    assert_eq!(setup.written(), ["amp2"]);
    assert_eq!(
        setup.calls(),
        [
            format!("{BOARD_REPORT} amp.brd"),
            format!("{SCHEMATIC_REPORT} amp.sch"),
            "import --output amp2.kicad_pro amp.brd amp.sch".into(),
        ]
    );
    for settings in std::fs::read_to_string(setup.path("kicad-cli.settings"))
        .unwrap()
        .lines()
    {
        assert!(!settings.is_empty() && !Path::new(settings).exists());
    }
}

#[tokio::test]
async fn a_schematic_beside_its_source_is_converted_elsewhere() {
    let setup = Setup::new("11.0.0", "");
    let import = |schematic: &Path, output: &str| {
        setup.import(json!({
            "schematic_file": schematic, "output_dir": setup.path(output),
        }))
    };
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("amp.sch");
    std::fs::write(&outside, "sheet").unwrap();
    for (source, in_output_folder) in [(setup.dir.path().join("amp.sch"), false), (outside, true)] {
        std::fs::write(setup.path("kicad-cli.calls"), "").unwrap();
        let output = format!("out/{in_output_folder}");
        let body = ok_json(&import(&source, &output).await);
        assert!(body["files"].to_string().contains("second.kicad_sch"));
        let calls = std::fs::read_to_string(setup.path("kicad-cli.calls")).unwrap();
        assert_eq!(calls.contains(".copperpour-import-"), in_output_folder);
    }
}

#[tokio::test]
async fn an_import_with_no_folder_outside_the_sources_is_refused() {
    // Its folder holds the system's temporary folder and output_dir.
    let source = tempfile::NamedTempFile::new().unwrap();
    for (failing, field, kind) in [
        ("", "schematic_file", "invalid_argument"),
        // Failures that another output_dir would not avoid.
        (r#"[ "$1" = pcb ] && exit 2"#, "board_file", "handler_error"),
        (
            r#"[ "$1" = sch ] && exit"#,
            "schematic_file",
            "handler_error",
        ),
    ] {
        let setup = Setup::new("11.0.0", failing);
        let mut args = json!({ "output_dir": setup.path("out/amp2") });
        args[field] = json!(source.path());
        let refused = setup.import(args).await;
        assert!(refused.is_error);
        let error = result_json(&refused);
        assert_eq!(error["error"]["kind"], kind, "{failing}: {error}");
        if kind == "invalid_argument" {
            assert_eq!(error["error"]["field"], "output_dir");
            let message = error["message"].to_string();
            assert!(message.contains("couldn't be created") && message.contains("outside"));
        }
        assert!(setup.written().is_empty());
    }
}

#[tokio::test]
async fn one_file_with_board_and_schematic_is_imported_once() {
    let two_boards = r#"[ "$1" = import ] && echo board > "${3%/*}/panel.kicad_pcb""#;
    let setup = Setup::new("11.0.0", two_boards);
    let source = setup.path("amp.brd");
    for args in [
        json!({ "board_file": source, "output_dir": setup.path("out/amp2") }),
        json!({
            "board_file": source, "schematic_file": setup.path("out/../amp.brd"),
            "output_dir": setup.path("out/both"),
        }),
    ] {
        let body = ok_json(&setup.import(args).await);
        assert_eq!(body["reports"].as_object().unwrap().len(), 2, "{body}");
        assert_eq!(body["boards"].as_array().unwrap().len(), 2, "{body}");
        assert!(body["notes"].to_string().contains("several boards"));
    }
    let imports: Vec<_> = setup
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("import"))
        .collect();
    assert_eq!(
        imports,
        [
            "import --output amp2.kicad_pro amp.brd",
            "import --output both.kicad_pro amp.brd"
        ]
    );
}

#[tokio::test]
async fn a_board_alone_needs_no_schematic_importer() {
    let setup = Setup::new("11.0.0", r#"[ "$1" = sch ] && exit 3"#);
    let body = ok_json(
        &setup
            .import(json!({
                "board_file": setup.path("amp.brd"), "output_dir": setup.path("out/amp2"),
            }))
            .await,
    );
    assert_eq!(
        body["reports"],
        json!({ "board": { "warnings": ["pcb part skipped"] } })
    );
}

#[tokio::test]
async fn kicad_10_imports_a_board_but_no_schematic() {
    let unmapped = r#"[ "${8##*/}" = unmapped.kicad_pcb ] && BOARD='(layer "UNDEFINED")'"#;
    let setup = Setup::new("10.0.9", unmapped);
    let board = setup.path("amp.brd");
    let refused = setup
        .import(json!({
            "board_file": board, "schematic_file": setup.path("amp.sch"),
            "output_dir": setup.path("out/amp2"),
        }))
        .await;
    assert!(refused.is_error);
    let error = result_json(&refused);
    assert_eq!(error["error"]["kind"], "unsupported_capability");
    assert_eq!(error["error"]["kicad_version"], "10.0.9");
    assert!(error["message"].to_string().contains("needs KiCad 11"));
    assert!(setup.calls().is_empty());
    assert!(setup.written().is_empty());

    let body = ok_json(
        &setup
            .import(json!({ "board_file": board, "output_dir": setup.path("out/amp2") }))
            .await,
    );
    assert_eq!(body["files"], json!(["amp2.kicad_pcb"]));
    assert_eq!(
        body["reports"]["board"]["warnings"],
        json!(["pcb part skipped"])
    );
    assert_eq!(body["project"], Value::Null);
    let notes = body["notes"].to_string();
    assert!(notes.contains("KiCad 10 reports no") && !notes.contains("UNDEFINED"));
    assert_eq!(setup.calls(), [format!("{BOARD_REPORT} amp.brd")]);

    let body = ok_json(
        &setup
            .import(json!({ "board_file": board, "output_dir": setup.path("out/unmapped") }))
            .await,
    );
    let notes = body["notes"].to_string();
    assert!(
        notes.contains("1 item(s) on the layer UNDEFINED"),
        "{notes}"
    );
}

#[tokio::test]
async fn an_existing_output_folder_is_left_alone() {
    let setup = Setup::new("11.0.0", "");
    std::fs::create_dir(setup.path("out/amp2")).unwrap();
    let refused = setup
        .import(json!({
            "board_file": setup.path("amp.brd"), "output_dir": setup.path("out/amp2"),
        }))
        .await;
    assert!(refused.is_error);
    let error = result_json(&refused);
    assert_eq!(error["error"]["kind"], "conflict");
    assert_eq!(error["error"]["paths"], json!([setup.path("out/amp2")]));
    assert!(error["message"].to_string().contains("already exists"));
    assert!(setup.calls().is_empty());
}

#[tokio::test]
async fn a_failed_import_writes_nothing() {
    for (version, failing, source, kind) in [
        (
            "11.0.0",
            r#"[ "$1" = pcb ] && exit 3"#,
            "board_file",
            "malformed_file",
        ),
        (
            "11.0.0",
            r#"[ "$1" = sch ] && exit 3"#,
            "schematic_file",
            "malformed_file",
        ),
        ("10.0.9", "exit 2", "board_file", "malformed_file"),
        (
            "11.0.0",
            r#"[ "$1" = sch ] && exit 2"#,
            "schematic_file",
            "handler_error",
        ),
        // KiCad 11 has this code for its own failures, so it stays reportable.
        ("11.0.0", "exit 2", "board_file", "handler_error"),
        (
            "11.0.0",
            r#"[ "$1" = import ] && exit 4"#,
            "board_file",
            "handler_error",
        ),
        ("10.0.9", "exit 1", "board_file", "handler_error"),
        ("broken", "", "board_file", "handler_error"),
    ] {
        let setup = Setup::new(version, &format!("echo why >&2\n{failing}"));
        let mut args = json!({ "output_dir": setup.path("out/amp2") });
        args[source] = json!(setup.path("amp.brd"));
        let refused = setup.import(args).await;
        assert!(refused.is_error);
        let error = result_json(&refused);
        assert_eq!(error["error"]["kind"], kind, "{version} {failing}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("why"), "{message}");
        if kind == "malformed_file" {
            assert_eq!(error["error"]["path"], setup.path("amp.brd"));
            assert!(message.contains(source), "{message}");
        }
        assert!(setup.written().is_empty(), "{version} {failing}");
    }
}

#[tokio::test]
async fn unusable_arguments_are_refused_before_an_import() {
    let mut setup = Setup::new("11.0.0", "");
    let board = setup.path("amp.brd");
    for (args, kind, field) in [
        (
            json!({ "output_dir": setup.path("out/amp2") }),
            "invalid_argument",
            json!("board_file"),
        ),
        (
            json!({ "board_file": board, "output_dir": "/" }),
            "invalid_argument",
            json!("output_dir"),
        ),
        (
            json!({ "board_file": board, "output_dir": setup.path("out/a\0b") }),
            "invalid_argument",
            json!("output_dir"),
        ),
        (
            json!({ "board_file": board, "output_dir": setup.path("none/amp2") }),
            "invalid_argument",
            json!("output_dir"),
        ),
        (
            json!({ "board_file": setup.path("none.brd"), "output_dir": setup.path("out/amp2") }),
            "file_not_found",
            Value::Null,
        ),
    ] {
        let refused = setup.import(args).await;
        assert!(refused.is_error);
        let error = result_json(&refused);
        assert_eq!(error["error"]["kind"], kind, "{error}");
        assert_eq!(error["error"]["field"], field, "{error}");
    }
    assert!(setup.calls().is_empty());

    setup.cli = setup.dir.path().join("no-kicad-cli");
    let refused = setup
        .import(json!({ "board_file": board, "output_dir": setup.path("out/amp2") }))
        .await;
    assert_eq!(result_json(&refused)["error"]["kind"], "plan_blocked");
    assert!(setup.written().is_empty());
}
