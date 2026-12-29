//! `downgrade_design` with a fake kicad-cli that prints what KiCad 11.0.0-rc1
//! printed for the same case.

use crate::tools::ServerConfig;
use copperpour_tool_api::test_support::{result_json, served_call};
use copperpour_tool_api::tools::cli::test_support::write_script;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const ELLIPSES: &str = "  [approximate] Ellipse graphics (2): Approximated by a polygon.";

/// A folder with a project and a kicad-cli that answers `version` and runs
/// `convert` for the rest, with the output as `$7` and the source as `$8`.
struct Setup {
    here: tempfile::TempDir,
    kicad_cli: PathBuf,
}

impl Setup {
    fn new(version: &str, convert: &str) -> Self {
        let here = tempfile::tempdir().unwrap();
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = version ] && {{ echo '{version}'; exit; }}\n\
             echo \"$*\" >> \"$0.asked\"\n{convert}\n"
        );
        let kicad_cli = write_script(here.path(), "kicad-cli", &script, "");
        let setup = Self { here, kicad_cli };
        std::fs::create_dir_all(setup.path("design/own.pretty")).unwrap();
        for name in [
            "d.kicad_pro",
            "d.kicad_pcb",
            "d.kicad_sym",
            "d.txt",
            "d.pretty",
        ] {
            std::fs::write(setup.path("design").join(name), name).unwrap();
        }
        setup
    }

    fn path(&self, name: &str) -> PathBuf {
        self.here.path().join(name)
    }

    async fn call(&self, source: &str, output: &str, more: Value) -> Value {
        let mut arguments = json!({ "source": self.path(source), "output": self.path(output) });
        let more = more.as_object().unwrap().clone();
        arguments.as_object_mut().unwrap().extend(more);
        call(&self.kicad_cli, arguments).await
    }

    /// Everything here but the fake and the source.
    fn left(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.here.path()).unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with("kicad-cli") && name != "design")
            .collect();
        names.sort();
        names
    }

    fn asked(&self) -> String {
        std::fs::read_to_string(self.path("kicad-cli.asked")).unwrap_or_default()
    }
}

async fn call(kicad_cli: &Path, arguments: Value) -> Value {
    let handler = crate::test_handler(ServerConfig {
        eager_toolsets: true,
        kicad_cli: kicad_cli.display().to_string(),
        ipc_address: String::new(),
        ..Default::default()
    })
    .await
    .unwrap();
    let result = served_call(&handler, "downgrade_design", arguments).await;
    let body = result_json(&result);
    assert_eq!(result.is_error, body.get("error").is_some(), "{body:#}");
    body
}

fn assert_refused(body: &Value, kind: &str, why: &str) {
    assert_eq!(body["error"]["kind"], kind, "{body:#}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains(why), "{message}");
}

#[tokio::test]
async fn a_copy_that_loses_features_is_written_only_when_that_is_allowed() {
    let setup = Setup::new("11.0.0", &format!("echo '{ELLIPSES}'\necho copy > \"$7\""));
    let changes = json!([{
        "action": "approximate",
        "feature": "Ellipse graphics",
        "count": 2,
        "detail": "Approximated by a polygon."
    }]);

    let planned = setup.call("design/d.kicad_pcb", "old.kicad_pcb", json!({}));
    let planned = planned.await;
    assert_eq!(planned["changes"], changes, "{planned:#}");
    assert_eq!(planned["data_loss"], true);
    assert_eq!(planned["written"], false);
    // Beside the output, only an apply stages.
    assert!(!setup.asked().contains(".copperpour-export-"));
    assert!(setup.left().is_empty(), "{:?}", setup.left());

    let apply = json!({ "dry_run": false });
    let refused = setup.call("design/d.kicad_pcb", "old.kicad_pcb", apply);
    let refused = refused.await;
    assert_refused(&refused, "plan_blocked", "allow_data_loss: true");
    let reason = "approximate: Ellipse graphics (2): Approximated by a polygon.";
    assert_eq!(refused["error"]["reasons"], json!([reason]));
    assert!(setup.left().is_empty(), "{:?}", setup.left());

    let allowed = json!({ "dry_run": false, "allow_data_loss": true, "target": "9.0" });
    let written = setup.call("design/d.kicad_pcb", "old.kicad_pcb", allowed);
    let written = written.await;
    assert_eq!(written["written"], true, "{written:#}");
    assert_eq!(written["changes"], changes);
    assert_eq!(setup.left(), ["old.kicad_pcb"]);
    let copy = std::fs::read_to_string(setup.path("old.kicad_pcb")).unwrap();
    assert_eq!(copy, "copy\n");
    let source = std::fs::read_to_string(setup.path("design/d.kicad_pcb")).unwrap();
    assert_eq!(source, "d.kicad_pcb");

    let asked = setup.asked();
    let last = asked.lines().last().unwrap();
    assert!(last.contains(".copperpour-export-"), "{last}");
    assert!(
        last.starts_with("pcb downgrade --target 9.0 --force -o /"),
        "{last}"
    );
}

/// KiCad 11.0.0-rc1 writes an empty symbol library for a relative path.
#[tokio::test]
async fn kicad_is_given_an_absolute_source() {
    let setup = Setup::new("11.0.0", "echo copy > \"$7\"");
    let relative = pathdiff(&setup.path("design/d.kicad_sym"));
    let output = setup.path("old.kicad_sym");
    let arguments = json!({ "source": relative, "output": output, "dry_run": false });
    let body = call(&setup.kicad_cli, arguments).await;
    assert_eq!(body["data_loss"], false, "{body:#}");
    assert_eq!(setup.left(), ["old.kicad_sym"]);
    let asked = setup.asked();
    assert!(
        asked
            .trim_end()
            .rsplit(' ')
            .next()
            .unwrap()
            .starts_with('/'),
        "{asked}"
    );
}

/// `path` from the current directory.
fn pathdiff(path: &Path) -> PathBuf {
    let up = std::env::current_dir().unwrap().components().count() - 1;
    let from_root = path.strip_prefix("/").unwrap();
    std::iter::repeat_n("..", up)
        .collect::<PathBuf>()
        .join(from_root)
}

#[tokio::test]
async fn kicad_10_and_a_missing_kicad_are_refused() {
    let setup = Setup::new("10.0.9", "echo copy > \"$7\"");
    let apply = json!({ "dry_run": false });
    let body = setup.call("design/d.kicad_pcb", "old.kicad_pcb", apply);
    let body = body.await;
    assert_refused(&body, "unsupported_capability", "needs KiCad 11 or later");
    assert_eq!(body["error"]["kicad_version"], "10.0.9");
    assert_eq!(setup.asked(), "");
    assert!(setup.left().is_empty());

    let arguments = json!({
        "source": setup.path("design/d.kicad_pcb"),
        "output": setup.path("old.kicad_pcb"),
    });
    let body = call(Path::new("/no/kicad-cli"), arguments.clone()).await;
    assert_refused(&body, "plan_blocked", "kicad-cli was not found");
    // It is there, but cannot be run.
    let body = call(&setup.path("design/d.txt"), arguments).await;
    assert_refused(&body, "handler_error", "Failed to spawn kicad-cli");
}

/// KiCad's own dry run exits 0 for both.
#[tokio::test]
async fn a_design_that_kicad_cannot_convert_is_refused_in_a_dry_run_too() {
    let local_power = "  [block] Local power symbols (1): The target would treat it as global \
                       power and merge nets across sheets.";
    let setup = Setup::new("11.0.0", &format!("echo '{local_power}'\nexit 2"));
    for dry_run in [true, false] {
        let more = json!({ "dry_run": dry_run, "allow_data_loss": true });
        let body = setup.call("design/d.kicad_sym", "old.kicad_sym", more);
        assert_refused(&body.await, "plan_blocked", "Local power symbols (1)");
        assert!(setup.left().is_empty());
    }

    let broken = "echo \"Expecting '(' in '$7/lib.kicad_sym', line 1460, offset 14.\" >&2\nexit 2";
    let setup = Setup::new("11.0.0", broken);
    let body = setup.call("design/d.kicad_pro", "old", json!({})).await;
    let file = setup.path("design/lib.kicad_sym");
    let named = format!("Expecting '(' in '{}', line 1460", file.display());
    assert_refused(&body, "plan_blocked", &named);

    // Not an answer about the design.
    let setup = Setup::new("11.0.0", "exit 134");
    let body = setup.call("design/d.kicad_pro", "old", json!({})).await;
    assert_refused(&body, "handler_error", "exited with 134");
    let setup = Setup::new("11.0.0", "exit 0");
    let apply = json!({ "dry_run": false });
    let body = setup.call("design/d.kicad_pro", "old", apply).await;
    assert_refused(&body, "handler_error", "wrote no copy");
    assert!(setup.left().is_empty());
}

#[tokio::test]
async fn paths_that_cannot_be_used_are_refused_before_kicad_runs() {
    let setup = Setup::new("11.0.0", "echo copy > \"$7\"");
    for (source, output, kind, why) in [
        ("design/d.txt", "old.txt", "invalid_argument", ".kicad_pro"),
        (
            "design/no.kicad_pcb",
            "o.kicad_pcb",
            "file_not_found",
            "no.kicad_pcb",
        ),
        (
            "design/d.pretty",
            "o.pretty",
            "invalid_argument",
            "must name a directory",
        ),
        (
            "design/\0.pretty",
            "o.pretty",
            "invalid_argument",
            "cannot open",
        ),
        (
            "design/no.pretty",
            "o.pretty",
            "file_not_found",
            "no.pretty",
        ),
        (
            "design/d.kicad_pcb",
            "design/d.kicad_pcb",
            "conflict",
            "already exists",
        ),
        ("design/d.kicad_pro", "design", "conflict", "already exists"),
        (
            "design/d.kicad_pcb",
            "old",
            "invalid_argument",
            "end in .kicad_pcb",
        ),
        (
            "design/d.kicad_pcb",
            "new/old.kicad_pcb",
            "invalid_argument",
            "Create it",
        ),
        (
            "design/d.kicad_pro",
            "new/../design/sub",
            "invalid_argument",
            "Create it",
        ),
        (
            "design/d.kicad_pro",
            "design/..",
            "invalid_argument",
            "must name a new",
        ),
        (
            "design/d.kicad_pcb",
            "\0.kicad_pcb",
            "invalid_argument",
            "cannot be used",
        ),
        (
            "design/d.kicad_pro",
            "design/own.pretty/../b",
            "invalid_argument",
            "must be outside",
        ),
        (
            "design/d.kicad_pro",
            "design/b",
            "invalid_argument",
            "must be outside",
        ),
        (
            "design/own.pretty",
            "design/own.pretty/o.pretty",
            "invalid_argument",
            "must be outside",
        ),
    ] {
        let more = json!({ "dry_run": false });
        assert_refused(&setup.call(source, output, more).await, kind, why);
        assert_eq!(setup.asked(), "", "{source}");
        assert!(setup.left().is_empty(), "{output}");
    }
    let source = setup.path("design/d.kicad_pcb");
    for (field, arguments) in [
        ("source", json!({ "source": "", "output": "o.kicad_pcb" })),
        ("output", json!({ "source": source, "output": "" })),
    ] {
        let body = call(&setup.kicad_cli, arguments).await;
        assert_refused(&body, "invalid_argument", field);
    }
}

#[tokio::test]
async fn an_output_that_cannot_be_written_is_refused() {
    let appears = "echo copy > \"$7\"\necho other > \"$(dirname \"$0\")/old.kicad_pcb\"";
    let setup = Setup::new("11.0.0", appears);
    let apply = json!({ "dry_run": false });
    let below_a_file = "design/d.txt/old.kicad_pcb";
    let body = setup.call("design/d.kicad_pcb", below_a_file, apply.clone());
    assert_refused(&body.await, "invalid_argument", "d.txt/old.kicad_pcb");
    assert_eq!(setup.asked(), "");

    // Written by another program while KiCad ran.
    let body = setup.call("design/d.kicad_pcb", "old.kicad_pcb", apply);
    assert_refused(&body.await, "conflict", "already exists");
    assert_eq!(setup.left(), ["old.kicad_pcb"]);
    let there = std::fs::read_to_string(setup.path("old.kicad_pcb")).unwrap();
    assert_eq!(there, "other\n");

    // An empty folder too, which a rename would replace.
    let appears = "mkdir \"$7\"\necho copy > \"$7/d\"\nmkdir \"$(dirname \"$0\")/old\"";
    let setup = Setup::new("11.0.0", appears);
    let apply = json!({ "dry_run": false });
    let body = setup.call("design/d.kicad_pro", "old", apply).await;
    assert_refused(&body, "conflict", "already exists");
    assert_eq!(setup.left(), ["old"]);
    let mut there = std::fs::read_dir(setup.path("old")).unwrap();
    assert!(there.next().is_none());

    let setup = Setup::new("11.0.0", "echo copy > \"$7\"");
    let locked = setup.path("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root may write there all the same.
    if std::fs::create_dir(locked.join("probe")).is_err() {
        let apply = json!({ "dry_run": false });
        let body = setup.call("design/d.kicad_pcb", "locked/o.kicad_pcb", apply);
        assert_refused(&body.await, "invalid_argument", "in a writable directory");
        assert_eq!(setup.asked(), "");
    } else {
        eprintln!("skipped the folder without write permission: running as root");
    }
}

/// The table that KiCad 11.0.0-rc1 wrote for this one, but for the directories.
#[tokio::test]
async fn the_library_tables_of_a_project_name_its_libraries() {
    let convert = r#"mkdir "$7"
cat > "$7/fp-lib-table" <<END
(fp_lib_table (version 7)
  (lib (name "var") (type "KiCad") (uri "$7/../../\${KIPRJMOD}/own.pretty") (options "") (descr ""))
  (lib (name "own") (type "KiCad") (uri "$7/own.pretty") (options "") (descr "see (uri docs)"))
  (lib (name "cwd") (type "KiCad") (uri "$7/../../src") (options "") (descr ""))
  (lib (name "far") (type "KiCad") (uri "$7/../../../far/Fuse.pretty") (options "") (descr "") (hidden))
)
END
mkdir "$7/libs"
cat > "$7/libs/sym-lib-table" <<END
(sym_lib_table (version 7)
  (lib (name "var") (type "KiCad") (uri "$7/../../\${KIPRJMOD}/libs/var.kicad_sym") (options "") (descr ""))
  (lib (name "own") (type "KiCad") (uri "$7/libs/own.kicad_sym") (options "") (descr ""))
)
END"#;
    let setup = Setup::new("11.0.0", convert);
    // `src` is also in the directory that the tests run in.
    let own = setup.path("design/own.pretty");
    let table = format!(
        r#"(fp_lib_table
  (version 7)
  (lib (name "var")(type "KiCad")(uri "${{KIPRJMOD}}/own.pretty")(options "")(descr ""))
  (lib (name "own")(type "KiCad")(uri "{}")(options "")(descr "see (uri docs)"))
  (lib (name "cwd")(type "KiCad")(uri "src")(options "")(descr ""))
  (lib (name "far")(type "KiCad")(uri "/far/Fuse.pretty")(options "")(descr "")(hidden))
)
"#,
        own.display()
    );
    std::fs::write(setup.path("design/fp-lib-table"), table).unwrap();
    // `${KIPRJMOD}` is the project's folder in a table of a subfolder too.
    std::fs::create_dir(setup.path("design/libs")).unwrap();
    let nested = setup.path("design/libs/own.kicad_sym");
    std::fs::write(&nested, "").unwrap();
    let table = format!(
        r#"(sym_lib_table
  (version 7)
  (lib (name "var")(type "KiCad")(uri "${{KIPRJMOD}}/libs/var.kicad_sym")(options "")(descr ""))
  (lib (name "own")(type "KiCad")(uri "{}")(options "")(descr ""))
)
"#,
        nested.display()
    );
    std::fs::write(setup.path("design/libs/sym-lib-table"), table).unwrap();
    let body = setup.call("design/d.kicad_pro", "old/", json!({ "dry_run": false }));
    let body = body.await;
    assert_eq!(body["written"], true, "{body:#}");
    assert_eq!(
        std::fs::read_to_string(setup.path("old/fp-lib-table")).unwrap(),
        r#"(fp_lib_table (version 7)
  (lib (name "var") (type "KiCad") (uri "${KIPRJMOD}/own.pretty") (options "") (descr ""))
  (lib (name "own") (type "KiCad") (uri "${KIPRJMOD}/own.pretty") (options "") (descr "see (uri docs)"))
  (lib (name "cwd") (type "KiCad") (uri "src") (options "") (descr ""))
  (lib (name "far") (type "KiCad") (uri "/far/Fuse.pretty") (options "") (descr "") (hidden))
)
"#
    );
    assert_eq!(
        std::fs::read_to_string(setup.path("old/libs/sym-lib-table")).unwrap(),
        r#"(sym_lib_table (version 7)
  (lib (name "var") (type "KiCad") (uri "${KIPRJMOD}/libs/var.kicad_sym") (options "") (descr ""))
  (lib (name "own") (type "KiCad") (uri "${KIPRJMOD}/libs/own.kicad_sym") (options "") (descr ""))
)
"#
    );
}

#[tokio::test]
async fn a_library_table_that_does_not_match_the_projects_is_not_published() {
    let convert = "mkdir \"$7\"\necho '(fp_lib_table (version 7))' > \"$7/fp-lib-table\"";
    let setup = Setup::new("11.0.0", convert);
    let apply = json!({ "dry_run": false });
    let body = setup.call("design/d.kicad_pro", "old", apply.clone());
    assert_refused(&body.await, "handler_error", "No such file");
    let row = r#"(fp_lib_table (lib (name "a") (type "KiCad") (uri "a") (options "") (descr "")))"#;
    std::fs::write(setup.path("design/fp-lib-table"), row).unwrap();
    let body = setup.call("design/d.kicad_pro", "old", apply);
    assert_refused(&body.await, "handler_error", "wrote 0 of the 1 rows");
    assert!(setup.left().is_empty());
}

/// Live: KiCad 10 refuses a KiCad 11 board with an elliptical outline, and runs
/// its DRC on the copy, alone and as part of a project.
///
///     KICAD_CLI=/usr/bin/kicad-cli-11 KICAD_10_CLI=/usr/bin/kicad-cli \
///     cargo test -p copperpour-tools-design --lib live_kicad_10 -- --ignored --nocapture
#[tokio::test]
#[ignore = "needs the kicad-cli of a real KiCad 11 and of a real KiCad 10"]
async fn live_kicad_10_opens_the_copy_of_an_elliptical_board() {
    let dir = tempfile::tempdir().unwrap();
    // With empty settings of its own, never the account's.
    let kicad = |variable: &str| {
        let cli = std::env::var(variable).unwrap();
        let settings = dir.path().join(format!("{variable}-settings"));
        let script = format!(
            "#!/bin/sh\nexport KICAD_CONFIG_HOME='{}'\nexec '{cli}' \"$@\"\n",
            settings.display()
        );
        write_script(dir.path(), variable, &script, "")
    };
    let (kicad_11, kicad_10) = (kicad("KICAD_CLI"), kicad("KICAD_10_CLI"));
    let path = |name: &str| dir.path().join(name);
    std::fs::create_dir(path("design")).unwrap();
    let ellipse = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse.kicad_pcb");
    std::fs::copy(ellipse, path("design/e.kicad_pcb")).unwrap();
    std::fs::write(path("design/e.kicad_pro"), "{}").unwrap();
    let kicad_10_opens = |board: PathBuf| {
        let report = dir.path().join("drc.json");
        let run = std::process::Command::new(&kicad_10)
            .args(["pcb", "drc", "--format", "json", "-o"])
            .args([&report, &board])
            .output()
            .unwrap();
        eprintln!("{}: {run:?}", board.display());
        run.status.success()
    };

    assert!(!kicad_10_opens(path("design/e.kicad_pcb")));
    for (source, output, board) in [
        ("design/e.kicad_pcb", "old.kicad_pcb", "old.kicad_pcb"),
        ("design/e.kicad_pro", "old", "old/e.kicad_pcb"),
    ] {
        let mut arguments = json!({ "source": path(source), "output": path(output) });
        let planned = call(&kicad_11, arguments.clone()).await;
        eprintln!("{planned:#}");
        assert_eq!(planned["changes"][0]["feature"], "Ellipse graphics");
        assert!(!path(output).exists());
        arguments["dry_run"] = json!(false);
        arguments["allow_data_loss"] = json!(true);
        let written = call(&kicad_11, arguments).await;
        assert_eq!(written["changes"], planned["changes"], "{written:#}");
        assert!(kicad_10_opens(path(board)));
    }
}
