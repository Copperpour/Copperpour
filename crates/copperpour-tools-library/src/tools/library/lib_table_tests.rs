use super::*;

pub(super) use copperpour_tool_api::test_support::test_ctx;

/// A lib-table in the exact shape KiCad writes it: CRLF-terminated and
/// TAB-indented.
///
/// Field values are escaped the way `quote_lib_table_string` writes them,
/// because a tempdir path is interpolated here and on Windows it contains
/// backslashes: an unescaped `…\template-fp-lib-table` reads back with a
/// TAB, so the entry pointed at a file that does not exist.
fn kicad_style_table(kind: &str, entries: &[(&str, &str, &str)]) -> String {
    let body: String = entries
        .iter()
        .map(|(nick, ty, uri)| {
            let (nick, ty, uri) = (
                escape_library_string(nick),
                escape_library_string(ty),
                escape_library_string(uri),
            );
            format!(
                "\t(lib (name \"{nick}\") (type \"{ty}\") (uri \"{uri}\") (options \"\") (descr \"\"))\r\n"
            )
        })
        .collect();
    format!("({kind}\r\n\t(version 7)\r\n{body})\r\n")
}

/// Serializes tests that set KICAD10_FOOTPRINT_DIR (process-wide env), the
/// way `sch_components`' `SYMBOL_DIR_ENV` does for the symbol equivalent.
static FOOTPRINT_DIR_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Point `KICAD10_FOOTPRINT_DIR` at `dir` for as long as the returned guard
/// lives.
///
/// Rust runs tests in threads of one process, so two tests setting this to
/// their own tempdir would race. Holding the lock serializes them, and
/// restoring the previous value keeps a developer's real KiCad environment
/// intact for whatever runs next.
fn footprint_dir_env(dir: &Path) -> FootprintDirEnv {
    let guard = FOOTPRINT_DIR_ENV.lock().unwrap_or_else(|e| e.into_inner());
    // var_os, not var: a value this process cannot decode as UTF-8 is still
    // one the developer set, and `var` would report it as absent, leaving
    // the restore to silently delete it.
    let previous = std::env::var_os("KICAD10_FOOTPRINT_DIR");
    // SAFETY: serialized by `FOOTPRINT_DIR_ENV` held in `FootprintDirEnv`.
    unsafe { std::env::set_var("KICAD10_FOOTPRINT_DIR", dir) };
    FootprintDirEnv {
        _guard: guard,
        previous,
    }
}

struct FootprintDirEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl Drop for FootprintDirEnv {
    fn drop(&mut self) {
        match &self.previous {
            // SAFETY: serialized by `FOOTPRINT_DIR_ENV` held in `self._guard`.
            Some(v) => unsafe { std::env::set_var("KICAD10_FOOTPRINT_DIR", v) },
            // SAFETY: serialized by `FOOTPRINT_DIR_ENV` held in `self._guard`.
            None => unsafe { std::env::remove_var("KICAD10_FOOTPRINT_DIR") },
        }
    }
}

#[tokio::test]
async fn list_footprint_libraries_reads_a_table_kicad_wrote() {
    // End-to-end regression for the user-visible symptom: on a stock KiCad
    // 10 install every library listing returned {"count": 0}, which left
    // place_component unable to resolve any Library:Footprint id. Drive the
    // real handler with a table in the exact shape KiCad writes.
    let tmp = tempfile::tempdir().unwrap();
    let pretty = tmp.path().join("MyParts.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let table = kicad_style_table(
        "fp_lib_table",
        &[("MyParts", "KiCad", &pretty.to_string_lossy())],
    );
    assert!(
        !table.contains("\n  (lib "),
        "fixture must be in KiCad's tab format, not the old needle's"
    );
    std::fs::write(tmp.path().join("fp-lib-table"), table).unwrap();

    let args = json!({
        "project": tmp.path().join("board.kicad_pro").to_string_lossy(),
        "scope": "project",
    });
    let res = handle_list_footprint_libraries(&args, &test_ctx())
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["count"], 1, "library not found: {out}");
    assert_eq!(out["libraries"][0]["nickname"], "MyParts");
    assert_eq!(
        out["libraries"][0]["path"].as_str().map(PathBuf::from),
        Some(pretty),
        "the resolved directory should be reported alongside the raw uri"
    );
}

#[tokio::test]
async fn list_footprint_libraries_expands_a_nested_table_of_env_var_uris() {
    // The two things that kept KiCad's ~155 bundled libraries invisible even
    // once the table parsed: a `(type "Table")` indirection, and entries
    // addressed as ${KICAD10_FOOTPRINT_DIR}/Foo.pretty.
    let tmp = tempfile::tempdir().unwrap();
    let shipped = tmp.path().join("share");
    let pretty = shipped.join("Resistor_SMD.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let _env = footprint_dir_env(&shipped);

    let nested = tmp.path().join("template-fp-lib-table");
    std::fs::write(
        &nested,
        kicad_style_table(
            "fp_lib_table",
            &[(
                "Resistor_SMD",
                "KiCad",
                "${KICAD10_FOOTPRINT_DIR}/Resistor_SMD.pretty",
            )],
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("fp-lib-table"),
        kicad_style_table(
            "fp_lib_table",
            &[("KiCad", "Table", &nested.to_string_lossy())],
        ),
    )
    .unwrap();

    let args = json!({
        "project": tmp.path().join("board.kicad_pro").to_string_lossy(),
        "scope": "project",
    });
    let res = handle_list_footprint_libraries(&args, &test_ctx())
        .await
        .unwrap();
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();

    assert_eq!(out["count"], 1, "nested table not expanded: {out}");
    assert_eq!(out["libraries"][0]["nickname"], "Resistor_SMD");
    assert_eq!(
        out["libraries"][0]["path"].as_str().map(PathBuf::from),
        Some(pretty),
        "env-var URI should resolve to a real directory"
    );
}

#[test]
fn parse_lib_table_reads_kicad10_crlf_tab_format() {
    // Regression: parse_lib_table hard-coded the needle `\n  (lib ` (LF +
    // exactly 2 spaces). KiCad writes these tables CRLF-terminated and
    // TAB-indented, so the needle never matched and every library listing
    // came back empty — which in turn made footprint placement unable to
    // resolve any `Library:Footprint` id.
    let content = kicad_style_table(
        "fp_lib_table",
        &[
            ("OpenDongle", "KiCad", "/tmp/OpenDongle"),
            ("wch-antenna", "KiCad", "/tmp/wch.pretty"),
        ],
    );
    assert!(
        !content.contains("\n  (lib "),
        "fixture must not contain the old LF/2-space needle"
    );

    let libs = parse_lib_table(&content);
    assert_eq!(libs.len(), 2, "parsed: {libs:?}");
    assert_eq!(libs[0]["nickname"], "OpenDongle");
    assert_eq!(libs[1]["uri"], "/tmp/wch.pretty");
}

#[test]
fn parse_lib_table_still_reads_two_space_indentation() {
    // this writer emits two-space indentation; both must work.
    let content = "(fp_lib_table\n  (version 7)\n  (lib (name \"Local\") (type \"KiCad\") (uri \"/tmp/local.pretty\") (options \"\") (descr \"\"))\n)\n";
    let libs = parse_lib_table(content);
    assert_eq!(libs.len(), 1);
    assert_eq!(libs[0]["nickname"], "Local");
}

#[test]
fn parse_lib_table_keeps_an_escaped_quote_in_a_description() {
    // Regression: fields were scraped with a substring scan that stopped at
    // the first raw `"`, so an escaped quote truncated the value — a descr
    // of `0.1" pitch` came back as `0.1\`. The parser decodes the escape.
    let content = "(fp_lib_table\n\t(lib (name \"Headers\") (type \"KiCad\") \
         (uri \"/tmp/h.pretty\") (options \"\") (descr \"0.1\\\" pitch headers\"))\n)\n";

    let libs = parse_lib_table(content);
    assert_eq!(libs.len(), 1, "parsed: {libs:?}");
    assert_eq!(libs[0]["description"], "0.1\" pitch headers");
    assert_eq!(libs[0]["uri"], "/tmp/h.pretty");
}

#[test]
fn parse_lib_table_reads_a_field_split_across_lines() {
    // The scan required the literal `(name "` — one space, quote next. A
    // table written with the value on its own line matched nothing and the
    // entry came back with every field empty.
    let content = concat!(
        "(fp_lib_table\n",
        "  (lib\n",
        "    (name\n",
        "      \"Split\")\n",
        "    (type \"KiCad\")\n",
        "    (uri \"/tmp/split.pretty\"))\n",
        ")\n",
    );

    let libs = parse_lib_table(content);
    assert_eq!(libs.len(), 1, "parsed: {libs:?}");
    assert_eq!(libs[0]["nickname"], "Split");
    assert_eq!(libs[0]["uri"], "/tmp/split.pretty");
}

#[test]
fn parse_lib_table_reads_an_escaped_windows_uri() {
    // A Windows URI is a string full of escape introducers, and the one
    // that bites is a path component starting with `t`: written escaped —
    // which is how KiCad and `quote_lib_table_string` write it — it must
    // come back as a backslash and a `t`, not a TAB.
    let content = concat!(
        "(fp_lib_table\r\n",
        "\t(lib (name \"Parts\") (type \"Table\")",
        " (uri \"C:\\\\Users\\\\me\\\\template-fp-lib-table\")",
        " (options \"\") (descr \"\"))\r\n",
        ")\r\n",
    );

    let libs = parse_lib_table(content);
    assert_eq!(libs.len(), 1, "parsed: {libs:?}");
    assert_eq!(libs[0]["uri"], r"C:\Users\me\template-fp-lib-table");
}

#[test]
fn parse_lib_table_skips_only_the_entry_that_does_not_parse() {
    // Entries are located textually so one unbalanced block cannot discard
    // the rest of the table, which a whole-file parse would.
    let content = concat!(
        "(fp_lib_table\n",
        "  (lib (name \"Good\") (type \"KiCad\") (uri \"/tmp/good.pretty\"))\n",
        "  (lib (name \"Bad\" (type \"KiCad\")\n",
        ")\n",
    );

    let libs = parse_lib_table(content);
    assert_eq!(libs.len(), 1, "parsed: {libs:?}");
    assert_eq!(libs[0]["nickname"], "Good");
}

#[test]
fn flatten_lib_table_follows_nested_table_entries() {
    // KiCad 10's default global table does not copy the ~155 bundled
    // libraries; it holds one `(type "Table")` entry pointing at the
    // template table that KiCad ships. Treating that as a library makes
    // every bundled library invisible.
    let tmp = tempfile::tempdir().unwrap();
    let leaf_dir = tmp.path().join("Resistor_SMD.pretty");
    std::fs::create_dir_all(&leaf_dir).unwrap();

    let nested = tmp.path().join("template-fp-lib-table");
    std::fs::write(
        &nested,
        kicad_style_table(
            "fp_lib_table",
            &[("Resistor_SMD", "KiCad", &leaf_dir.to_string_lossy())],
        ),
    )
    .unwrap();

    let root = kicad_style_table(
        "fp_lib_table",
        &[("KiCad", "Table", &nested.to_string_lossy())],
    );

    let libs = flatten_lib_table(&root, 0, None);
    assert_eq!(libs.len(), 1, "nested table not followed: {libs:?}");
    assert_eq!(libs[0]["nickname"], "Resistor_SMD");
    assert_eq!(
        libs[0]["path"].as_str().map(PathBuf::from),
        Some(leaf_dir),
        "resolved path missing"
    );
}

#[test]
fn flatten_lib_table_stops_at_a_self_referencing_table() {
    // A table that points at itself must not recurse forever.
    let tmp = tempfile::tempdir().unwrap();
    let table = tmp.path().join("fp-lib-table");
    std::fs::write(
        &table,
        kicad_style_table(
            "fp_lib_table",
            &[("Loop", "Table", &table.to_string_lossy())],
        ),
    )
    .unwrap();

    let content = std::fs::read_to_string(&table).unwrap();
    assert!(flatten_lib_table(&content, 0, None).is_empty());
}

#[test]
fn is_lib_id_separates_library_ids_from_paths() {
    assert!(is_lib_id("Resistor_SMD:R_0402"));
    assert!(is_lib_id("MyParts:Weird:Name")); // only the first colon splits

    // Paths, by separator.
    assert!(!is_lib_id(r"C:\KiCad\R.kicad_mod"));
    assert!(!is_lib_id("/usr/share/kicad/R.kicad_mod"));
    assert!(!is_lib_id("Resistor_SMD.pretty/R.kicad_mod"));
    // No colon at all.
    assert!(!is_lib_id("R_0402.kicad_mod"));
}

#[test]
fn a_windows_drive_relative_path_is_not_a_library_id() {
    // `C:R.kicad_mod` means R.kicad_mod in drive C's current directory. It
    // has a colon and no separator, so it is shaped exactly like a lib id;
    // the one-letter prefix is what gives it away.
    assert!(!is_lib_id("C:R_0402.kicad_mod"));
    assert!(!is_lib_id("d:board.kicad_mod"));
    // Two letters is a nickname again — no drive is named "Ab".
    assert!(is_lib_id("Ab:R_0402"));
}

#[test]
fn an_absent_lib_table_is_not_an_error() {
    // Every caller checks both the global and project tables, and a project
    // without its own is the normal case.
    let tmp = tempfile::tempdir().unwrap();
    let absent = tmp.path().join("fp-lib-table");
    assert_eq!(read_lib_table_checked(&absent), Ok(Vec::new()));
}

#[test]
fn an_unreadable_lib_table_is_an_error_not_an_empty_list() {
    // Reading a directory as a file fails with something other than
    // NotFound on every platform, which is the case that must not be
    // folded into "0 libraries" — that is the symptom of the very bug this
    // module fixes.
    let tmp = tempfile::tempdir().unwrap();
    let dir_as_table = tmp.path().join("fp-lib-table");
    std::fs::create_dir(&dir_as_table).unwrap();

    let err = read_lib_table_checked(&dir_as_table)
        .expect_err("a table that exists but cannot be read must be reported");
    assert!(err.contains("fp-lib-table"), "must name the table: {err}");
}

#[tokio::test]
async fn list_footprint_libraries_reports_an_unreadable_table() {
    // The handler-level half: this used to surface a read error via `?`
    // before the table read was centralised, and must still.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("fp-lib-table")).unwrap();

    let args = json!({
        "project": tmp.path().join("board.kicad_pro").to_string_lossy(),
        "scope": "project",
    });
    let res = handle_list_footprint_libraries(&args, &test_ctx())
        .await
        .unwrap();
    assert!(
        res.is_error,
        "an unreadable table must not report zero libraries: {:?}",
        res.content
    );
}

#[test]
fn a_missing_footprint_path_names_itself() {
    // Without the existence check the caller's read fails with a bare
    // "os error 2" that never mentions the file, so the message is the
    // point of the test.
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("nope.kicad_mod");
    let err = resolve_footprint_path(&missing.to_string_lossy(), None)
        .expect_err("a nonexistent path must not resolve");
    assert!(err.contains("nope.kicad_mod"), "must name the file: {err}");
    assert!(
        err.contains("Library:Footprint"),
        "should say what the alternative is: {err}"
    );
}

#[test]
fn a_directory_is_not_a_footprint() {
    // is_file, not exists — a .pretty directory would otherwise resolve and
    // fail confusingly at read time.
    let tmp = tempfile::tempdir().unwrap();
    assert!(resolve_footprint_path(&tmp.path().to_string_lossy(), None).is_err());
}

#[test]
fn an_existing_footprint_path_resolves_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("R_0805.kicad_mod");
    std::fs::write(&file, "(footprint \"R_0805\")").unwrap();
    assert_eq!(
        resolve_footprint_path(&file.to_string_lossy(), None).unwrap(),
        file
    );
}

#[test]
fn a_project_registered_library_resolves() {
    // register_footprint_library writes to the project fp-lib-table by
    // default, so a global-only lookup could not see anything it
    // registered — the default workflow resolved to "library not found".
    let tmp = tempfile::tempdir().unwrap();
    let pretty = tmp.path().join("MyProjLib.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join("Foo.kicad_mod"), "(footprint \"Foo\")").unwrap();
    std::fs::write(
        tmp.path().join("fp-lib-table"),
        kicad_style_table(
            "fp_lib_table",
            &[("MyProjLib", "KiCad", &pretty.to_string_lossy())],
        ),
    )
    .unwrap();

    assert_eq!(
        resolve_footprint_path("MyProjLib:Foo", Some(tmp.path())).unwrap(),
        pretty.join("Foo.kicad_mod")
    );
    // Without the project dir it is invisible, which is the bug.
    assert!(resolve_footprint_path("MyProjLib:Foo", None).is_err());
}

#[test]
fn an_unregistered_nickname_falls_back_to_the_conventional_pretty_dir() {
    // A stock install whose global table is missing or unreadable can
    // still serve Resistor_SMD:R_0402 from <libdir>/Resistor_SMD.pretty.
    let tmp = tempfile::tempdir().unwrap();
    let pretty = tmp.path().join("Fallback_Lib.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join("R_1.kicad_mod"), "(footprint \"R_1\")").unwrap();
    let _env = footprint_dir_env(tmp.path());

    assert_eq!(
        resolve_footprint_path("Fallback_Lib:R_1", None).unwrap(),
        pretty.join("R_1.kicad_mod")
    );
}

#[test]
fn a_missing_library_error_names_the_nickname_and_attempted_locations() {
    let tmp = tempfile::tempdir().unwrap();
    let _env = footprint_dir_env(tmp.path());
    let err = resolve_footprint_path("NoSuchLib:R_1", Some(tmp.path()))
        .expect_err("an unknown nickname must not resolve");
    assert!(err.contains("NoSuchLib"), "must name the library: {err}");
    assert!(
        err.contains("libraries known"),
        "should count the known libraries: {err}"
    );
    assert!(
        err.contains("NoSuchLib.pretty"),
        "should list the attempted fallback location: {err}"
    );
}

#[test]
fn expand_lib_uri_expands_a_kicad_env_var() {
    let tmp = tempfile::tempdir().unwrap();
    let pretty = tmp.path().join("Resistor_SMD.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let _env = footprint_dir_env(tmp.path());

    assert_eq!(
        expand_lib_uri("${KICAD10_FOOTPRINT_DIR}/Resistor_SMD.pretty", None),
        Some(pretty)
    );
    assert_eq!(
        expand_lib_uri("/plain/path", None),
        Some(PathBuf::from("/plain/path")),
        "a non-variable URI must pass through untouched"
    );
}

static TEMPLATE_DIR_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct TemplateDirEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl Drop for TemplateDirEnv {
    fn drop(&mut self) {
        match &self.previous {
            // SAFETY: serialized by `TEMPLATE_DIR_ENV` held in `self._guard`.
            Some(v) => unsafe { std::env::set_var("KICAD10_TEMPLATE_DIR", v) },
            // SAFETY: serialized by `TEMPLATE_DIR_ENV` held in `self._guard`.
            None => unsafe { std::env::remove_var("KICAD10_TEMPLATE_DIR") },
        }
    }
}

fn template_dir_env(dir: &Path) -> TemplateDirEnv {
    let guard = TEMPLATE_DIR_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("KICAD10_TEMPLATE_DIR");
    // SAFETY: serialized by `TEMPLATE_DIR_ENV` held in `TemplateDirEnv`.
    unsafe { std::env::set_var("KICAD10_TEMPLATE_DIR", dir) };
    TemplateDirEnv {
        _guard: guard,
        previous,
    }
}

#[test]
fn expand_lib_uri_expands_template_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let sym_table = tmp.path().join("sym-lib-table");
    std::fs::write(&sym_table, "(sym_lib_table)\n").unwrap();
    let _env = template_dir_env(tmp.path());

    assert_eq!(
        expand_lib_uri("${KICAD10_TEMPLATE_DIR}/sym-lib-table", None),
        Some(sym_table)
    );
}

#[test]
fn kiprjmod_resolves_against_the_tables_own_directory() {
    // The default register_footprint_library scope is "project", which
    // writes ${KIPRJMOD}/… entries — the common case, not an edge (#61
    // repro case 1 was exactly this).
    let tmp = tempfile::tempdir().unwrap();
    let pretty = tmp.path().join("MyParts.pretty");
    std::fs::create_dir_all(&pretty).unwrap();
    let table = tmp.path().join("fp-lib-table");
    std::fs::write(
        &table,
        "(fp_lib_table\n\t(version 7)\n\t(lib (name \"MyParts\") (type \"KiCad\") (uri \"${KIPRJMOD}/MyParts.pretty\") (options \"\") (descr \"\"))\n)\n",
    )
    .unwrap();

    let libs = read_lib_table_checked(&table).unwrap();
    assert_eq!(libs.len(), 1);
    assert_eq!(
        libs[0]["path"].as_str().map(PathBuf::from),
        Some(pretty),
        "a project-scoped ${{KIPRJMOD}} URI must resolve via the table's directory"
    );

    // Without a project context (direct call, no table), it must not
    // resolve rather than guess.
    assert_eq!(expand_lib_uri("${KIPRJMOD}/MyParts.pretty", None), None);
}

#[test]
fn table_root_element_matches_the_table_kind() {
    // Credit: PR #54 — the scaffold was hardcoded to fp_lib_table, so
    // registering a symbol library on a machine with no global
    // sym-lib-table wrote a file KiCad rejects.
    assert_eq!(
        table_root_element(Path::new("sym-lib-table")),
        "sym_lib_table"
    );
    assert_eq!(
        table_root_element(Path::new("C:/proj/sym-lib-table")),
        "sym_lib_table"
    );
    assert_eq!(
        table_root_element(Path::new("fp-lib-table")),
        "fp_lib_table"
    );
}

#[tokio::test]
async fn registering_a_symbol_library_scaffolds_a_sym_root() {
    let tmp = tempfile::tempdir().unwrap();
    let table = tmp.path().join("sym-lib-table");
    let repaired = register_in_lib_table(&table, "MySyms", "${KIPRJMOD}/my.kicad_sym", "KiCad")
        .await
        .unwrap();
    assert!(!repaired, "a fresh scaffold has nothing to repair");
    let content = std::fs::read_to_string(&table).unwrap();
    assert!(
        content.starts_with("(sym_lib_table"),
        "scaffold root must match the table kind, got: {content}"
    );
    assert!(content.contains("\"MySyms\""));
}

/// A sym-lib-table an older build wrote with an `(fp_lib_table` root is
/// rejected wholesale by KiCad ("has type FOOTPRINT but expected SYMBOL;
/// skipping"). #54 stopped new files being written that way; without a
/// repair the existing ones stay broken through every later registration.
const BROKEN_SYM_TABLE: &str = "(fp_lib_table\n  (version 7)\n  (lib (name \"Old\") (type \"KiCad\") (uri \"/abs/old.kicad_sym\") (options \"\") (descr \"\"))\n)\n";

#[tokio::test]
async fn an_existing_sym_table_with_an_fp_root_is_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    let table = tmp.path().join("sym-lib-table");
    std::fs::write(&table, BROKEN_SYM_TABLE).unwrap();

    let repaired = register_in_lib_table(&table, "MySyms", "/abs/my.kicad_sym", "KiCad")
        .await
        .unwrap();

    assert!(
        repaired,
        "the wrong root must be reported, not fixed mutely"
    );
    let content = std::fs::read_to_string(&table).unwrap();
    assert!(
        content.starts_with("(sym_lib_table"),
        "root must be repaired, got: {content}"
    );
    assert!(!content.contains("fp_lib_table"), "{content}");
    assert!(
        content.contains("\"Old\""),
        "existing entry lost: {content}"
    );
    assert!(content.contains("\"MySyms\""), "{content}");
}

/// The idempotent "already registered" early return used to skip the write
/// entirely, so re-registering the same nickname left the bad root in place.
#[tokio::test]
async fn a_repair_still_lands_when_the_nickname_is_already_registered() {
    let tmp = tempfile::tempdir().unwrap();
    let table = tmp.path().join("sym-lib-table");
    std::fs::write(&table, BROKEN_SYM_TABLE).unwrap();

    let repaired = register_in_lib_table(&table, "Old", "/abs/old.kicad_sym", "KiCad")
        .await
        .unwrap();

    assert!(repaired);
    let content = std::fs::read_to_string(&table).unwrap();
    assert!(content.starts_with("(sym_lib_table"), "{content}");
    assert_eq!(
        content.matches("(lib ").count(),
        1,
        "an already-registered nickname must not be duplicated: {content}"
    );
}

#[test]
fn register_footprint_library_schema_exposes_opt_in_replacement() {
    let registration = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|tool| tool.name == "register_footprint_library")
        .expect("library must expose register_footprint_library");
    let replace = &registration.input_schema["properties"]["replace_existing"];

    assert_eq!(replace["type"], "boolean");
    assert_eq!(replace["default"], false);
    assert_eq!(
        registration.input_schema["required"],
        json!(["library_path", "nickname"])
    );
}

/// #211: registering a nickname that already exists silently reported
/// success while changing nothing, so a stale project URI could not be
/// corrected and the caller could not tell. The footprint half gained a
/// reported state and `replace_existing` in #205; the symbol half kept
/// the old always-`true` shape, which left the API asymmetric.
#[tokio::test]
async fn register_symbol_library_reports_that_it_changed_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    let table = project.parent().unwrap().join("sym-lib-table");
    let original = "(sym_lib_table
  (version 7)
  (lib (name \"Parts\") (type \"KiCad\") (uri \"C:/stale/Parts.kicad_sym\") (options \"keep=1\") (descr \"keep me\"))
)
";
    std::fs::write(&table, original).unwrap();

    let result = handle_register_symbol_library(
        &json!({
            "library_path": tmp.path().join("lib").join("Parts.kicad_sym"),
            "nickname": "Parts",
            "project": project
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(
        output["state"], "unchanged",
        "a no-op must say so rather than reporting a bare success: {output}"
    );
    assert_eq!(std::fs::read_to_string(&table).unwrap(), original);
}

#[tokio::test]
async fn register_symbol_library_reports_a_new_entry_as_inserted() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();

    let result = handle_register_symbol_library(
        &json!({
            "library_path": tmp.path().join("lib").join("Parts.kicad_sym"),
            "nickname": "Parts",
            "project": project
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(output["state"], "inserted", "{output}");
}

/// The point of the issue: a stale URI must be correctable, and the entry's
/// own options/descr must survive the correction.
#[tokio::test]
async fn register_symbol_library_replaces_a_stale_uri_when_asked() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    std::fs::write(&project, "{}").unwrap();
    let library = tmp.path().join("test").join("Parts.kicad_sym");
    std::fs::write(&library, "(kicad_symbol_lib)").unwrap();
    let table = project.parent().unwrap().join("sym-lib-table");
    std::fs::write(
        &table,
        "(sym_lib_table
  (version 7)
  (lib (name \"Parts\") (type \"KiCad\") (uri \"C:/stale/Parts.kicad_sym\") (options \"keep=1\") (descr \"keep me\"))
)
",
    )
    .unwrap();

    let result = handle_register_symbol_library(
        &json!({
            "library_path": library,
            "nickname": "Parts",
            "project": project,
            "replace_existing": true
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(output["state"], "updated", "{output}");
    let written = std::fs::read_to_string(&table).unwrap();
    assert!(
        !written.contains("C:/stale"),
        "stale URI must be gone:
{written}"
    );
    assert!(
        written.contains("keep=1") && written.contains("keep me"),
        "the entry's own metadata must survive:
{written}"
    );
}

#[tokio::test]
async fn register_symbol_library_rejects_a_non_boolean_replace_existing() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    let result = handle_register_symbol_library(
        &json!({
            "library_path": tmp.path().join("lib").join("Parts.kicad_sym"),
            "nickname": "Parts",
            "project": project,
            "replace_existing": "yes"
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error, "{:?}", result.content);
}

#[tokio::test]
async fn register_footprint_library_keeps_existing_uri_by_default() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    let table = project.parent().unwrap().join("fp-lib-table");
    let original = "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"C:/stale/Parts.pretty\") (options \"keep=1\") (descr \"keep me\"))\n)\n";
    std::fs::write(&table, original).unwrap();

    let result = handle_register_footprint_library(
        &json!({
            "library_path": tmp.path().join("lib").join("Parts.pretty"),
            "nickname": "Parts",
            "project": project
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(output["state"], "unchanged");
    assert_eq!(std::fs::read_to_string(table).unwrap(), original);
}

#[tokio::test]
async fn register_footprint_library_replaces_uri_portably_and_preserves_entry_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join(".git")).unwrap();
    let project = tmp.path().join("test").join("board.kicad_pro");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    std::fs::write(&project, "{}").unwrap();
    let library = tmp.path().join("lib").join("Parts.pretty");
    std::fs::create_dir_all(&library).unwrap();
    let table = project.parent().unwrap().join("fp-lib-table");
    let original = "(fp_lib_table\n\t(version 7)\n\t(lib (name \"Other\") (type \"KiCad\") (uri \"${KIPRJMOD}/other.pretty\") (options \"\") (descr \"other\"))\n\t(lib (name \"Parts\") (type \"KiCad\") (uri \"C:/stale/Parts.pretty\") (options \"keep=1\") (descr \"keep me\"))\n)\n";
    std::fs::write(&table, original).unwrap();

    let result = handle_register_footprint_library(
        &json!({
            "library_path": library,
            "nickname": "Parts",
            "project": project,
            "replace_existing": true
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(output["state"], "updated");
    assert_eq!(output["uri"], "${KIPRJMOD}/../lib/Parts.pretty");

    let updated = std::fs::read_to_string(table).unwrap();
    assert!(updated.starts_with("(fp_lib_table\n\t(version 7)"));
    assert!(
        updated.contains("(name \"Other\") (type \"KiCad\") (uri \"${KIPRJMOD}/other.pretty\")")
    );
    assert!(updated.contains("(name \"Parts\") (type \"KiCad\") (uri \"${KIPRJMOD}/../lib/Parts.pretty\") (options \"keep=1\") (descr \"keep me\")"));
    assert!(!updated.contains("C:/stale"));
}

/// The whole reported failure, end to end: two projects side by side under
/// one parent, the same nickname registered in each. Before, both resolved
/// to a stray table in the parent, so the second call reported `unchanged`
/// against the first project's entry and neither project ever saw one.
#[tokio::test]
async fn registering_by_project_directory_keeps_two_projects_apart() {
    let tmp = tempfile::tempdir().unwrap();
    let alpha = tmp.path().join("alpha");
    let beta = tmp.path().join("beta");
    std::fs::create_dir_all(&alpha).unwrap();
    std::fs::create_dir_all(&beta).unwrap();
    let library = tmp.path().join("shared.kicad_sym");
    std::fs::write(&library, "(kicad_symbol_lib)\n").unwrap();

    let register = |project: std::path::PathBuf| {
        let library = library.clone();
        async move {
            handle_register_symbol_library(
                &json!({
                    "library_path": library,
                    "nickname": "Shared",
                    "project": project
                }),
                &test_ctx(),
            )
            .await
            .unwrap()
        }
    };

    let first = register(alpha.clone()).await;
    let second = register(beta.clone()).await;

    assert!(!first.is_error, "{:?}", first.content);
    assert!(!second.is_error, "{:?}", second.content);
    let first: serde_json::Value = serde_json::from_str(&result_text(&first)).unwrap();
    let second: serde_json::Value = serde_json::from_str(&result_text(&second)).unwrap();
    assert_eq!(first["state"], "inserted");
    assert_eq!(
        second["state"], "inserted",
        "the second project must get its own entry, not `unchanged`"
    );

    assert!(
        alpha.join("sym-lib-table").exists(),
        "alpha must carry its own table"
    );
    assert!(
        beta.join("sym-lib-table").exists(),
        "beta must carry its own table"
    );
    assert!(
        !tmp.path().join("sym-lib-table").exists(),
        "nothing may be written above the projects"
    );
}

/// A project argument that names nothing is refused instead of resolving to
/// its parent and reporting success there.
#[tokio::test]
async fn registering_against_a_missing_project_refuses_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("parts.kicad_sym");
    std::fs::write(&library, "(kicad_symbol_lib)\n").unwrap();

    let result = handle_register_symbol_library(
        &json!({
            "library_path": library,
            "nickname": "Parts",
            "project": tmp.path().join("no-such-project")
        }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error, "{:?}", result.content);
    assert!(!tmp.path().join("sym-lib-table").exists());
}

#[tokio::test]
async fn register_footprint_library_rejects_duplicate_nicknames_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("board.kicad_pro");
    let table = tmp.path().join("fp-lib-table");
    let duplicate = "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/one\") (options \"\") (descr \"\"))\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/two\") (options \"\") (descr \"\"))\n)\n";
    std::fs::write(&table, duplicate).unwrap();

    let result = handle_register_footprint_library(
        &json!({
            "library_path": tmp.path().join("Parts.pretty"),
            "nickname": "Parts",
            "project": project,
            "replace_existing": true
        }),
        &test_ctx(),
    )
    .await
    .expect("a malformed table is a tool error, not a transport error");

    assert!(result.is_error);
    let output: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(output["error"]["kind"], "invalid_argument");
    assert_eq!(output["error"]["field"], "nickname");
    assert_eq!(std::fs::read_to_string(table).unwrap(), duplicate);
}

#[test]
fn stale_library_table_source_is_rejected_without_overwriting_newer_content() {
    let tmp = tempfile::tempdir().unwrap();
    let table = tmp.path().join("fp-lib-table");
    let original = "(fp_lib_table\n  (version 7)\n)\n";
    std::fs::write(&table, original).unwrap();
    let prepared = "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/parts\") (options \"\") (descr \"\"))\n)\n";
    let newer = "(fp_lib_table\n  (version 7)\n  (lib (name \"Other\") (type \"KiCad\") (uri \"/other\") (options \"\") (descr \"\"))\n)\n";
    std::fs::write(&table, newer).unwrap();

    let error = persist_lib_table_registration(&table, original, prepared)
        .expect_err("a stale expected table must conflict");
    assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
    assert_eq!(std::fs::read_to_string(table).unwrap(), newer);
}

#[test]
fn a_correct_root_and_a_mention_inside_a_descr_are_left_alone() {
    let ok = "(fp_lib_table\n  (version 7)\n)\n".to_string();
    assert_eq!(
        repair_table_root(ok.clone(), "fp_lib_table"),
        (ok, false),
        "a correct table must not be rewritten"
    );

    // The wrong token appears, but not as the root element.
    let nested = "(sym_lib_table\n  (lib (name \"X\") (descr \"copied from fp_lib_table\"))\n)\n"
        .to_string();
    assert_eq!(
        repair_table_root(nested.clone(), "sym_lib_table"),
        (nested, false),
        "only the root element may be rewritten"
    );
}

#[tokio::test]
async fn bounded_catalogue_search_proves_an_extra_match_across_libraries() {
    let fixture = crate::test_support::core_fixture("reference_prefix_kicad10/Device.kicad_sym");
    let content = std::fs::read_to_string(&fixture).unwrap();
    let names = top_level_symbol_names(&content).unwrap();
    assert_eq!(names, ["R"]);
    // Each library supplies exactly one match. Lookahead must cross the
    // library boundary to distinguish exactly full from truncated.
    let query = "r".to_string();
    let per_library = 1;
    let entries = vec![
        ("first".into(), fixture.display().to_string()),
        ("second".into(), fixture.display().to_string()),
    ];
    for (limit, shown, truncated) in [
        (0, 0, true),
        (per_library, per_library, true),
        (per_library * 2, per_library * 2, false),
    ] {
        let hits = search_symbol_entries(
            &SymbolNameCache::default(),
            entries.clone(),
            Default::default(),
            &query,
            limit,
        )
        .await;
        let body: serde_json::Value =
            serde_json::from_str(&result_text(&search_response(&query, &hits, limit))).unwrap();
        assert_eq!(body["shown"], shown);
        assert_eq!(body["count"], shown);
        assert_eq!(body["truncated"], truncated);
        assert_eq!(body["results"].as_array().unwrap().len(), shown);
        if shown > 0 {
            assert_eq!(body["results"][0]["library"], "first");
        }
    }
    let hits = search_symbol_entries(
        &SymbolNameCache::default(),
        entries,
        Default::default(),
        "no-such-symbol-issue16",
        0,
    )
    .await;
    assert!(hits.is_empty());
    let body: serde_json::Value =
        serde_json::from_str(&result_text(&search_response("none", &hits, 0))).unwrap();
    assert_eq!(body["truncated"], false);
}

#[tokio::test]
async fn bounded_footprint_search_proves_an_extra_match_across_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let native = crate::test_support::core_fixture("socket_kicad10.kicad_mod");
    let mut libraries = Vec::new();
    for name in ["first", "second"] {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::copy(&native, folder.join("Match.kicad_mod")).unwrap();
        libraries.push(json!({"nickname": name, "path": folder}));
    }
    for (limit, shown, truncated) in [(0, 0, true), (1, 1, true), (2, 2, false), (3, 2, false)] {
        let hits = search_footprint_entries(libraries.clone(), "match", limit).await;
        let body: serde_json::Value =
            serde_json::from_str(&result_text(&search_response("Match", &hits, limit))).unwrap();
        assert_eq!(body["shown"], shown);
        assert_eq!(body["count"], shown);
        assert_eq!(body["truncated"], truncated);
        assert_eq!(body["results"].as_array().unwrap().len(), shown);
    }
    assert!(
        search_footprint_entries(libraries, "absent", 0)
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn bounded_catalogue_listing_is_served_with_full_count_and_sample() {
    let handler = crate::test_handler(test_ctx().config.clone())
        .await
        .unwrap();
    let fixture = crate::test_support::core_fixture("symbol_fields_kicad10.kicad_sym");
    let names = ["FIELDS_BARE", "FIELDS_FULL"];
    handler
        .context()
        .router
        .load("library")
        .await
        .expect("library registered");
    for (limit, shown) in [
        (json!(0), 0),
        (json!(1.0), 1),
        (json!(names.len()), names.len()),
    ] {
        let response = handler.handle_message(json!({"jsonrpc":"2.0", "id":2, "method":"tools/call",
            "params":{"name":"list_symbols_in_library", "arguments":{"library_path":fixture,"limit":limit}}})).await.unwrap().result.unwrap();
        assert_eq!(response["isError"], false, "{response}");
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["count"], names.len());
        assert_eq!(body["shown"], shown);
        assert_eq!(body["truncated"], shown < names.len());
        assert_eq!(body["symbols"], json!(&names[..shown]));
    }
}

#[test]
fn bounded_tool_schemas_refuse_negative_limits_and_accept_integral_floats() {
    for (tool, args) in [
        (
            "list_symbols_in_library",
            json!({"library_path":"missing.kicad_sym"}),
        ),
        ("search_symbols", json!({"query":"R"})),
        ("search_footprints", json!({"query":"R"})),
    ] {
        let def = tools::<crate::tools::Standalone>()
            .into_iter()
            .find(|def| def.name == tool)
            .unwrap();
        for (limit, valid) in [
            (json!(-1), false),
            (json!(1.5), false),
            (json!(0), true),
            (json!(1.0), true),
        ] {
            let mut args = args.clone();
            args["limit"] = limit;
            assert_eq!(def.input_validator.is_valid(&args), valid, "{tool}: {args}");
        }
    }
}

#[tokio::test]
async fn bounded_tools_refuse_invalid_limits_through_served_dispatch() {
    let mut config = test_ctx().config.clone();
    config.auto_load_toolsets = true;
    let handler = crate::test_handler(config).await.unwrap();
    for (tool, args) in [
        (
            "list_symbols_in_library",
            json!({"library_path":"missing.kicad_sym"}),
        ),
        ("search_symbols", json!({"query":"R"})),
        ("search_footprints", json!({"query":"R"})),
    ] {
        for limit in [json!(-1), json!(1.5), json!("1"), json!(null), json!(true)] {
            let mut args = args.clone();
            args["limit"] = limit;
            let response = handler
                .handle_message(json!({"jsonrpc":"2.0", "id":3, "method":"tools/call",
                "params":{"name":tool, "arguments":args}}))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(response["isError"], true, "{tool}: {response}");
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], "limit", "{tool}: {body}");
        }
    }
}

#[tokio::test]
async fn list_symbols_parses_kicad10_crlf_tab_format() {
    // Regression: 0.2.0 hard-coded the needle `\n  (symbol "` (LF +
    // exactly 2 spaces) and so returned 0 symbols for every real KiCad
    // library. On disk those files are CRLF-terminated and TAB-indented
    // (KiCad 10, format version 20251024), so the needle never matched.
    // Build a fixture in that exact on-disk shape and confirm we now find
    // the top-level symbols and skip the nested `_N_M` sub-units.
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("kicad10.kicad_sym");
    let unit = |name: &str| {
        format!("\t(symbol \"{name}\"\r\n\t\t(symbol \"{name}_0_1\"\r\n\t\t)\r\n\t)\r\n")
    };
    let content = format!(
        "(kicad_symbol_lib\r\n\t(version 20251024)\r\n\t(generator \"kicad_symbol_editor\")\r\n{}{})\r\n",
        unit("R_ohm"),
        unit("LED"),
    );
    // Sanity: the fixture really is CRLF + TAB and lacks the old needle.
    assert!(content.contains("\r\n"));
    assert!(
        !content.contains("\n  (symbol \""),
        "fixture must not contain the old LF/2-space needle"
    );
    std::fs::write(&lib, content).unwrap();

    let args = json!({ "library_path": lib.to_string_lossy() });
    let res = handle_list_symbols_in_library(&args, &test_ctx())
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let text = match res.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        out["count"], 2,
        "expected 2 top-level symbols (R_ohm, LED), got: {text}"
    );
    let names: Vec<String> = serde_json::from_value(out["symbols"].clone()).unwrap();
    assert!(names.contains(&"R_ohm".to_string()), "names={names:?}");
    assert!(names.contains(&"LED".to_string()), "names={names:?}");
    assert!(
        !names.iter().any(|n| n.ends_with("_0_1")),
        "sub-units must not leak into the listing: {names:?}"
    );
}

pub(super) fn result_text(res: &CallToolResult) -> String {
    copperpour_tool_api::test_support::result_text(res).to_owned()
}

/// A served `tools/call` round trip, shared by the modules that drive tools
/// through dispatch (`structured_error_kind_tests`, `unregister_tests`), so
/// schema, router and handler are all under test the same way.
pub(super) async fn served_call(
    name: &str,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-lib.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(text)
        .unwrap_or_else(|_| panic!("{name} returned non-JSON body: {text}"));
    (is_error, parsed)
}

/// Build a temp "project dir" containing a `sym-lib-table` that references a
/// single `.kicad_sym` library, returning the project dir path. The URI is
/// absolute (not `${KICAD_*}`) so it resolves without KiCad env vars.
fn write_project_sym_lib(tmp: &tempfile::TempDir, nick: &str, lib_body: &str) -> PathBuf {
    let lib_file = tmp.path().join(format!("{nick}.kicad_sym"));
    std::fs::write(&lib_file, lib_body).unwrap();
    let uri = lib_file.to_string_lossy().replace('\\', "/");
    let table = format!(
        "(sym_lib_table\n  (lib (name \"{nick}\") (type \"Normal\") (uri \"{uri}\") (options \"\") (descr \"\"))\n)\n",
    );
    std::fs::write(tmp.path().join("sym-lib-table"), table).unwrap();
    tmp.path().to_path_buf()
}

#[tokio::test]
async fn get_symbol_info_parses_kicad10_pins_and_props() {
    // Regression: get_symbol_info hard-coded `  (symbol "NAME"` / `\n    (pin `
    // string searches and only consulted the GLOBAL table, so it returned
    // "not found" for every real KiCad 10 symbol (CRLF + TAB files) and could
    // never resolve project libraries. Fixture is a KiCad-10-shaped (CRLF +
    // TAB) library resolved via a project sym-lib-table; we expect pins +
    // properties read from the tree, with the nested _1_1 unit's pins
    // collected recursively.
    let tmp = tempfile::tempdir().unwrap();
    let body = concat!(
        "(kicad_symbol_lib\r\n",
        "\t(version 20251024)\r\n",
        "\t(generator \"kicad_symbol_editor\")\r\n",
        "\t(symbol \"T1\"\r\n",
        "\t\t(property \"Reference\" \"Q\" (at 0 5.08 0))\r\n",
        "\t\t(property \"Value\" \"T1\" (at 0 -5.08 0))\r\n",
        "\t\t(symbol \"T1_1_1\"\r\n",
        "\t\t\t(pin input line (at -5.08 2.54 0) (length 2.54) (name \"G\") (number \"1\"))\r\n",
        "\t\t\t(pin output line (at 5.08 0 180) (length 2.54) (name \"S\") (number \"3\"))\r\n",
        "\t\t)\r\n",
        "\t)\r\n",
        ")\r\n",
    );
    let proj = write_project_sym_lib(&tmp, "testlib", body);

    let args = json!({
        "lib_id": "testlib:T1",
        "project_dir": proj.to_string_lossy(),
    });
    let res = handle_get_symbol_info(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["pin_count"], 2, "full result: {out}");
    let numbers: Vec<&str> = out["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["number"].as_str().unwrap_or(""))
        .collect();
    assert!(numbers.contains(&"1"), "pins: {out}");
    assert!(numbers.contains(&"3"), "pins: {out}");
    let g_pin = out["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["number"] == "1")
        .unwrap();
    assert_eq!(g_pin["type"], "input", "{g_pin}");
    assert_eq!(g_pin["name"], "G", "{g_pin}");
    assert_eq!(out["properties"]["Reference"], "Q", "{out}");
    assert_eq!(out["properties"]["Value"], "T1", "{out}");
}

const EXTENDS_DERIVED_LIB: &str = "\
(kicad_symbol_lib
  (version 20251024)
  (symbol \"Base\"
    (symbol \"Base_1_1\"
      (pin input line (at -5.08 2.54 0) (length 2.54) (name \"G\") (number \"1\"))
      (pin output line (at 5.08 0 180) (length 2.54) (name \"S\") (number \"3\"))
    )
  )
  (symbol \"Derived\"
    (extends \"Base\")
    (property \"Reference\" \"U\" (at 0 5.08 0))
    (property \"Value\" \"Derived\" (at 0 -5.08 0))
  )
)
";

#[test]
fn resolve_symbol_pins_inherits_from_base() {
    let root = parse_sexp(EXTENDS_DERIVED_LIB).unwrap();
    let derived = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some("Derived"))
        .unwrap();
    let pins = resolve_symbol_pins(&root, derived);
    let numbers: Vec<&str> = pins
        .iter()
        .map(|p| p.node.find_str("number").unwrap_or(""))
        .collect();
    assert_eq!(
        pins.len(),
        2,
        "derived symbol should inherit base pins: {numbers:?}"
    );
    assert!(numbers.contains(&"1"), "{numbers:?}");
    assert!(numbers.contains(&"3"), "{numbers:?}");
}

#[tokio::test]
async fn get_symbol_info_resolves_extends_pins() {
    // Derived symbol (extends Base) has no own pins; get_symbol_info must
    // follow the extends chain and report the base's pins.
    let tmp = tempfile::tempdir().unwrap();
    let proj = write_project_sym_lib(&tmp, "testlib", EXTENDS_DERIVED_LIB);
    let args = json!({
        "lib_id": "testlib:Derived",
        "project_dir": proj.to_string_lossy(),
    });
    let res = handle_get_symbol_info(&args, &test_ctx()).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(
        out["pin_count"], 2,
        "derived symbol should inherit 2 base pins: {out}"
    );
    let numbers: Vec<&str> = out["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["number"].as_str().unwrap_or(""))
        .collect();
    assert!(numbers.contains(&"1"), "pins: {out}");
    assert!(numbers.contains(&"3"), "pins: {out}");
    assert_eq!(out["properties"]["Reference"], "U", "{out}");
}

/// A `.kicad_sym` file no table registers is read by `library_path` and
/// `symbol_name`, with the pins and properties `lib_id` gives for the same
/// file through a table, extends chain included; the answer names the
/// file instead of a library nickname.
#[tokio::test]
async fn get_symbol_info_reads_an_unregistered_library_by_path() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = write_project_sym_lib(&tmp, "testlib", EXTENDS_DERIVED_LIB);
    let registered = handle_get_symbol_info(
        &json!({ "lib_id": "testlib:Derived", "project_dir": proj.to_string_lossy() }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let registered: serde_json::Value = serde_json::from_str(&result_text(&registered)).unwrap();

    let unregistered = tempfile::tempdir().unwrap();
    let path = unregistered.path().join("loose.kicad_sym");
    std::fs::write(&path, EXTENDS_DERIVED_LIB).unwrap();
    let res = handle_get_symbol_info(
        &json!({ "library_path": path.to_string_lossy(), "symbol_name": "Derived" }),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(!res.is_error, "handler errored: {:?}", res.content);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["library_path"], path.display().to_string(), "{out}");
    assert_eq!(out["name"], "Derived", "{out}");
    assert!(out.get("lib_id").is_none(), "{out}");
    assert!(out.get("library").is_none(), "{out}");
    for key in ["pin_count", "pins", "properties"] {
        assert_eq!(out[key], registered[key], "{key}: {out}");
    }
    assert_eq!(out["pin_count"], 2, "{out}");
}

/// The symbol is named one way, by `lib_id` or by `library_path` with
/// `symbol_name`, and a path must be an existing `.kicad_sym` holding it.
#[tokio::test]
async fn get_symbol_info_refuses_a_mixed_or_unusable_library_path() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("loose.kicad_sym");
    std::fs::write(&path, EXTENDS_DERIVED_LIB).unwrap();
    let path = path.to_string_lossy().to_string();
    let missing = tmp
        .path()
        .join("missing.kicad_sym")
        .to_string_lossy()
        .to_string();
    let wrong_type = tmp
        .path()
        .join("loose.kicad_mod")
        .to_string_lossy()
        .to_string();
    for (args, kind, field) in [
        (
            json!({ "lib_id": "Device:R", "library_path": path, "symbol_name": "Derived" }),
            "invalid_argument",
            Some("library_path"),
        ),
        (
            json!({ "library_path": path }),
            "invalid_argument",
            Some("symbol_name"),
        ),
        (
            json!({ "lib_id": "Device:R", "symbol_name": "R" }),
            "invalid_argument",
            Some("symbol_name"),
        ),
        (
            json!({ "library_path": wrong_type, "symbol_name": "Derived" }),
            "invalid_argument",
            Some("library_path"),
        ),
        (
            json!({ "library_path": missing, "symbol_name": "Derived" }),
            "file_not_found",
            None,
        ),
        (
            json!({ "library_path": path, "symbol_name": "Derived", "project_dir": "." }),
            "invalid_argument",
            Some("project_dir"),
        ),
    ] {
        let res = handle_get_symbol_info(&args, &test_ctx()).await.unwrap();
        assert!(res.is_error, "{args}");
        let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        assert_eq!(out["error"]["kind"], kind, "{args}: {out}");
        if let Some(field) = field {
            assert_eq!(out["error"]["field"], field, "{args}: {out}");
        }
    }

    let res = handle_get_symbol_info(
        &json!({ "library_path": path, "symbol_name": "Nope" }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(res.is_error);
    let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
    assert_eq!(out["error"]["field"], "symbol_name", "{out}");
    assert!(
        out["message"]
            .as_str()
            .unwrap_or("")
            .contains("Symbol 'Nope' not found in library"),
        "{out}"
    );
}

#[test]
fn resolve_symbol_pins_follows_multilevel_chain() {
    let src = "\
(kicad_symbol_lib
  (symbol \"C\"
    (symbol \"C_1_1\"
      (pin passive line (at 0 5.08 0) (length 2.54) (name \"C1\") (number \"1\"))
    )
  )
  (symbol \"B\" (extends \"C\"))
  (symbol \"A\" (extends \"B\"))
)";
    let root = parse_sexp(src).unwrap();
    let a = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some("A"))
        .unwrap();
    let pins = resolve_symbol_pins(&root, a);
    let numbers: Vec<&str> = pins
        .iter()
        .map(|p| p.node.find_str("number").unwrap_or(""))
        .collect();
    assert_eq!(numbers, vec!["1"], "A→B→C should resolve to C's pin");
}

#[test]
fn resolve_symbol_pins_handles_cycle() {
    let src = "\
(kicad_symbol_lib
  (symbol \"A\"
    (extends \"B\")
    (symbol \"A_1_1\"
      (pin passive line (at 0 5.08 0) (length 2.54) (name \"A1\") (number \"1\"))
    )
  )
  (symbol \"B\"
    (extends \"A\")
    (symbol \"B_1_1\"
      (pin passive line (at 0 -5.08 0) (length 2.54) (name \"B2\") (number \"2\"))
    )
  )
)";
    let root = parse_sexp(src).unwrap();
    let a = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some("A"))
        .unwrap();
    let pins = resolve_symbol_pins(&root, a);
    let numbers: Vec<&str> = pins
        .iter()
        .map(|p| p.node.find_str("number").unwrap_or(""))
        .collect();
    // Terminates (no hang). KiCad's GetSafeRootSymbol stops at the last
    // symbol before the cycle, B, and shows its pins only (#712).
    assert_eq!(numbers, vec!["2"]);
}

#[test]
fn resolve_symbol_pins_missing_base_falls_back() {
    let src = "\
(kicad_symbol_lib
  (symbol \"Orphan\"
    (extends \"NoSuch\")
    (symbol \"Orphan_1_1\"
      (pin passive line (at 0 5.08 0) (length 2.54) (name \"P\") (number \"7\"))
    )
  )
)";
    let root = parse_sexp(src).unwrap();
    let orphan = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some("Orphan"))
        .unwrap();
    let pins = resolve_symbol_pins(&root, orphan);
    let numbers: Vec<&str> = pins
        .iter()
        .map(|p| p.node.find_str("number").unwrap_or(""))
        .collect();
    // Missing base: walk stops, returns Orphan's own pin (no panic).
    assert_eq!(numbers, vec!["7"]);
}

#[test]
fn resolve_symbol_pins_takes_a_derived_symbols_pins_from_its_root() {
    let src = "\
(kicad_symbol_lib
  (symbol \"Base\"
    (symbol \"Base_1_1\"
      (pin input line (at 0 5.08 0) (length 2.54) (name \"BASE_G\") (number \"1\"))
    )
  )
  (symbol \"Derived\"
    (extends \"Base\")
    (symbol \"Derived_1_1\"
      (pin output line (at 0 -5.08 0) (length 2.54) (name \"DERIVED_G\") (number \"1\"))
    )
  )
)";
    let root = parse_sexp(src).unwrap();
    let derived = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some("Derived"))
        .unwrap();
    let pins = resolve_symbol_pins(&root, derived);
    // KiCad shows a derived symbol's root's pins, never its own
    // (`LIB_SYMBOL::GetGraphicalPins`, #712): base's pin "1".
    assert_eq!(pins.len(), 1, "{pins:?}");
    assert_eq!(pins[0].name(), "BASE_G");
    assert_eq!(pins[0].number(), "1");
}

/// A library body with one top-level symbol per name, as KiCad writes it.
fn symbol_library(names: &[&str]) -> String {
    let mut body = "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n".to_string();
    for name in names {
        body.push_str(&format!(
            "\t(symbol \"{name}\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t)\n"
        ));
    }
    body.push_str(")\n");
    body
}

/// The names a search for `query` finds over `entries`, through `cache`.
async fn cached_names(
    cache: &SymbolNameCache,
    entries: &[(String, String)],
    query: &str,
) -> Vec<String> {
    search_symbol_entries(
        cache,
        entries.to_vec(),
        Default::default(),
        query,
        usize::MAX - 1,
    )
    .await
    .iter()
    .map(|hit| hit["id"].as_str().unwrap().to_string())
    .collect()
}

/// #1582: a search through the name cache, cold and warm, finds what reading
/// each library afresh finds, over every symbol library KiCad wrote for the
/// fixtures.
#[tokio::test]
async fn symbol_name_cache_finds_what_a_fresh_read_finds() {
    let dir = crate::test_support::core_fixture("");
    let mut entries: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "kicad_sym"))
        .map(|path| {
            (
                path.file_stem().unwrap().to_string_lossy().into_owned(),
                path.display().to_string(),
            )
        })
        .collect();
    entries.sort();
    assert!(entries.len() > 10, "{entries:?}");
    let cache = SymbolNameCache::default();
    for query in ["", "r", "pin", "_", "no-such-symbol-1582"] {
        let fresh: Vec<String> = entries
            .iter()
            .flat_map(|(nickname, path)| {
                search_lib_symbols(nickname, &std::fs::read_to_string(path).unwrap(), query)
            })
            .map(|hit| hit["id"].as_str().unwrap().to_string())
            .collect();
        for pass in ["cold", "warm"] {
            assert_eq!(
                cached_names(&cache, &entries, query).await,
                fresh,
                "{query:?} {pass}"
            );
        }
    }
}

/// #1582: the cache reads a library again when its length or its modified
/// time changes, and keeps its names while both are as recorded, which is
/// the documented limit of the key.
#[tokio::test]
async fn symbol_name_cache_reads_a_changed_library_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Parts.kicad_sym");
    let entries = [("Parts".to_string(), path.display().to_string())];
    let set_modified = |at: std::time::SystemTime| {
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    let start = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let cache = SymbolNameCache::default();

    std::fs::write(&path, symbol_library(&["OLD_1582"])).unwrap();
    set_modified(start);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:OLD_1582"]
    );

    // Another length.
    std::fs::write(&path, symbol_library(&["OLD_1582", "NEW_1582"])).unwrap();
    set_modified(start);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:NEW_1582", "Parts:OLD_1582"]
    );

    // The same length, a later modified time.
    std::fs::write(&path, symbol_library(&["OLD_1582", "ALT_1582"])).unwrap();
    set_modified(start + std::time::Duration::from_secs(60));
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:ALT_1582", "Parts:OLD_1582"]
    );

    // The same length and modified time: the names recorded are kept.
    std::fs::write(&path, symbol_library(&["OLD_1582", "TWO_1582"])).unwrap();
    set_modified(start + std::time::Duration::from_secs(60));
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:ALT_1582", "Parts:OLD_1582"]
    );
}

/// #1582: a library that does not parse, or is missing, is skipped as before
/// and not kept, so it is searched once it is fixed or back.
#[tokio::test]
async fn symbol_name_cache_keeps_no_library_it_could_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Parts.kicad_sym");
    let entries = [("Parts".to_string(), path.display().to_string())];
    let cache = SymbolNameCache::default();

    assert!(cached_names(&cache, &entries, "1582").await.is_empty());
    assert!(!cache.holds(&path));

    std::fs::write(&path, "(kicad_symbol_lib\n\t(symbol \"BAD_1582\"\n").unwrap();
    assert!(top_level_symbol_names(&std::fs::read_to_string(&path).unwrap()).is_err());
    assert!(cached_names(&cache, &entries, "1582").await.is_empty());
    assert!(!cache.holds(&path));

    std::fs::write(&path, symbol_library(&["GOOD_1582"])).unwrap();
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:GOOD_1582"]
    );
    assert!(cache.holds(&path));

    // A cached library that stops parsing, or goes missing, is dropped.
    std::fs::write(&path, "(kicad_symbol_lib\n\t(symbol \"GOOD_1582\"\n").unwrap();
    assert!(cached_names(&cache, &entries, "1582").await.is_empty());
    assert!(!cache.holds(&path));
    std::fs::write(&path, symbol_library(&["GOOD_1582"])).unwrap();
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:GOOD_1582"]
    );
    std::fs::remove_file(&path).unwrap();
    assert!(cached_names(&cache, &entries, "1582").await.is_empty());
    assert!(!cache.holds(&path));
}

/// #1582: a library read less than [`SETTLED`] after its modified time is
/// read again on the next search, so a same-length rewrite in the same step
/// of the file system's clock is found. Once settled, it is reused.
#[tokio::test]
async fn symbol_name_cache_reads_a_library_changed_just_before_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Parts.kicad_sym");
    let entries = [("Parts".to_string(), path.display().to_string())];
    let set_modified = |at: std::time::SystemTime| {
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    let cache = SymbolNameCache::default();
    // An hour ahead: never 2 s older than a read, however slowly this runs.
    let now = std::time::SystemTime::now();
    let unsettled = now + std::time::Duration::from_secs(3600);

    std::fs::write(&path, symbol_library(&["OLD_1582"])).unwrap();
    set_modified(unsettled);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:OLD_1582"]
    );
    std::fs::write(&path, symbol_library(&["NEW_1582"])).unwrap();
    set_modified(unsettled);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:NEW_1582"]
    );

    // Settled: the same rewrite under an old time is not read again.
    let old = now - std::time::Duration::from_secs(3600);
    set_modified(old);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:NEW_1582"]
    );
    std::fs::write(&path, symbol_library(&["TWO_1582"])).unwrap();
    set_modified(old);
    assert_eq!(
        cached_names(&cache, &entries, "1582").await,
        ["Parts:NEW_1582"]
    );
}

/// #1582: each search keeps only the libraries of the tables it read.
#[tokio::test]
async fn symbol_name_cache_forgets_libraries_no_longer_searched() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (
        dir.path().join("A.kicad_sym"),
        dir.path().join("B.kicad_sym"),
    );
    std::fs::write(&a, symbol_library(&["A_1582"])).unwrap();
    std::fs::write(&b, symbol_library(&["B_1582"])).unwrap();
    let entry = |name: &str, path: &Path| (name.to_string(), path.display().to_string());
    let cache = SymbolNameCache::default();

    let both = [entry("A", &a), entry("B", &b)];
    assert_eq!(
        cached_names(&cache, &both, "1582").await,
        ["A:A_1582", "B:B_1582"]
    );
    assert!(cache.holds(&a) && cache.holds(&b));

    assert_eq!(
        cached_names(&cache, &[entry("A", &a)], "1582").await,
        ["A:A_1582"]
    );
    assert!(cache.holds(&a));
    assert!(!cache.holds(&b));
}

#[tokio::test]
async fn search_lib_symbols_matches_underscore_names_and_skips_units() {
    // Pure check of the per-library matcher factored out of search_symbols:
    // top-level symbols with underscores must be returned verbatim, and the
    // nested _0_1 unit sub-symbols must not leak into results.
    let body = concat!(
        "(kicad_symbol_lib\r\n\t(version 20251024)\r\n",
        "\t(symbol \"FOO_BAR\"\r\n\t\t(symbol \"FOO_BAR_0_1\")\r\n\t)\r\n",
        "\t(symbol \"LED\"\r\n\t\t(symbol \"LED_0_1\")\r\n\t)\r\n",
        ")\r\n",
    );
    let results = search_lib_symbols("projlib", body, "foo");
    let names: Vec<&str> = results
        .iter()
        .map(|r| r["name"].as_str().unwrap_or(""))
        .collect();
    assert!(names.contains(&"FOO_BAR"), "names={names:?}");
    assert_eq!(results[0]["library"], "projlib");
    assert_eq!(results[0]["id"], "projlib:FOO_BAR");
    assert!(
        !names.iter().any(|n| n.ends_with("_0_1")),
        "sub-units leaked: {names:?}"
    );
}

mod symbol_source_tests {
    use super::super::*;
    use copperpour_schematic_editor::library::SymbolLibrarySource;

    /// The bug this fixes: a library registered in the project table was
    /// invisible to placement, which only scanned the KiCad install dirs.
    #[test]
    fn project_table_entry_is_offered_before_the_install_dirs() {
        let proj = tempfile::tempdir().unwrap();
        let lib = proj.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let file = lib.join("vendor-parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        std::fs::write(
            proj.path().join("sym-lib-table"),
            format!(
                "(sym_lib_table\n  (version 7)\n  (lib (name \"MyParts\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"))\n)\n",
                file.display()
            ),
        )
        .unwrap();

        let src = KiCadSymbolSource::new(Some(proj.path().to_path_buf()));
        let candidates = src.candidates("MyParts");

        assert_eq!(
            candidates.first(),
            Some(&file),
            "the project table entry must be tried first, got {candidates:?}"
        );
    }

    /// `${KIPRJMOD}` resolves against the table's own directory, not the env.
    #[test]
    fn kiprjmod_uri_resolves_against_the_project_dir() {
        let proj = tempfile::tempdir().unwrap();
        let lib = proj.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let file = lib.join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        std::fs::write(
            proj.path().join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"Proj\") (type \"KiCad\") (uri \"${KIPRJMOD}/lib/parts.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();

        let src = KiCadSymbolSource::new(Some(proj.path().to_path_buf()));
        assert!(
            src.candidates("Proj").contains(&file),
            "${{KIPRJMOD}} must expand to the project dir"
        );
    }

    /// A stock install with no global table keeps working. Points
    /// KICAD10_SYMBOL_DIR at a tempdir rather than asserting against whatever
    /// KiCad is installed — CI has none, so the fallback would have no
    /// directory to derive from and the assertion would be vacuous at best.
    #[test]
    fn without_a_global_table_a_nickname_falls_back_to_the_conventional_layout() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let install = tempfile::tempdir().unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` for the duration of this test.
        unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", install.path()) };

        let config = tempfile::tempdir().unwrap();
        let src =
            KiCadSymbolSource::with_global_table(None, Some(config.path().join("sym-lib-table")));
        let candidates = src.candidates("Device");
        assert!(
            candidates.contains(&install.path().join("Device.kicad_symdir")),
            "expected the symdir fallback, got {candidates:?}"
        );
        assert!(
            candidates.contains(&install.path().join("Device.kicad_sym")),
            "expected the single-file fallback, got {candidates:?}"
        );
        assert_eq!(src.unavailable("Device"), None);
    }

    /// #1591: both install lookups require a single normal path component.
    #[test]
    fn invalid_nicknames_get_no_install_paths() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let install = tempfile::tempdir().unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` for the duration of this test.
        unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", install.path()) };

        let config = tempfile::tempdir().unwrap();
        let src =
            KiCadSymbolSource::with_global_table(None, Some(config.path().join("sym-lib-table")));
        for nickname in [
            "",
            ".",
            "..",
            "C:MyParts",
            "parts\0name",
            "../outside/MyParts",
            "a/b",
            "a/",
            "a\\b",
            "/abs/MyParts",
            "C:\\abs\\MyParts",
        ] {
            assert!(src.candidates(nickname).is_empty(), "{nickname:?}");
            assert!(src.readable_paths(nickname).is_empty(), "{nickname:?}");
        }
        for nickname in ["Device", "power"] {
            let file = install.path().join(format!("{nickname}.kicad_sym"));
            assert!(src.candidates(nickname).contains(&file), "{nickname}");
            assert!(src.readable_paths(nickname).contains(&file), "{nickname}");
        }
    }

    /// #1591, served: `get_symbol_info` and `copy_symbol` do not read a library
    /// a path-like nickname reaches from the install's symbol directory. Each
    /// gives its existing refusal, writes nothing and captures no bug report.
    /// `KICAD_CONFIG_HOME` names an empty folder, so no global table row of that
    /// nickname can answer instead.
    ///
    /// The env lock is held across the awaits: the served calls read
    /// `KICAD10_SYMBOL_DIR` and `KICAD_CONFIG_HOME`, and the test's runtime
    /// drives no other task.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn symbol_reads_refuse_a_path_like_nickname() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("symbols");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::copy(
            crate::test_support::core_fixture("reference_prefix_kicad10/Device.kicad_sym"),
            outside.join("MyParts.kicad_sym"),
        )
        .unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe {
            std::env::set_var("KICAD10_SYMBOL_DIR", &install);
            std::env::set_var("KICAD_CONFIG_HOME", root.path().join("config"));
        }

        let lib_id = "../outside/MyParts:R";
        let target = root.path().join("Copies.kicad_sym");
        let not_found = "no library '../outside/MyParts' in the project or global sym-lib-table, \
                         nor in the installed KiCad symbol libraries";
        for (tool, arguments, kind) in [
            (
                "get_symbol_info",
                json!({ "lib_id": lib_id }),
                "file_not_found",
            ),
            (
                "copy_symbol",
                json!({ "lib_id": lib_id, "target_library_path": target, "name": "R2" }),
                "invalid_argument",
            ),
        ] {
            let (is_error, body, captured) =
                crate::test_support::served_tool(tool, arguments).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], kind, "{tool}: {body}");
            if kind == "invalid_argument" {
                assert_eq!(body["error"]["field"], "lib_id", "{tool}: {body}");
            }
            let message = body["message"].as_str().unwrap_or_default();
            assert!(message.contains(not_found), "{tool}: {body}");
            assert_eq!(captured, 0, "{tool}: {body}");
        }
        assert!(!target.exists());
    }

    /// A library table as KiCad 10 writes one, one row per `(name, uri,
    /// disabled)`.
    fn sym_lib_table(rows: &[(&str, &Path, bool)]) -> String {
        let mut table = String::from("(sym_lib_table\n\t(version 7)\n");
        for (name, uri, disabled) in rows {
            table.push_str(&format!(
                "\t(lib (name \"{name}\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"){})\n",
                uri.display().to_string().replace('\\', "/"),
                if *disabled { " (disabled)" } else { "" }
            ));
        }
        table.push_str(")\n");
        table
    }

    /// Puts `KICAD_CONFIG_HOME` back when a test that set it ends.
    struct ConfigHome(Option<std::ffi::OsString>);
    impl Drop for ConfigHome {
        fn drop(&mut self) {
            match self.0.take() {
                // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
                Some(value) => unsafe { std::env::set_var("KICAD_CONFIG_HOME", value) },
                // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
                None => unsafe { std::env::remove_var("KICAD_CONFIG_HOME") },
            }
        }
    }

    /// A `(type "Table")` row naming the nested table at `uri`.
    fn nested_table_row(uri: &Path) -> String {
        format!(
            "\t(lib (name \"KiCad\") (type \"Table\") (uri \"{}\") (options \"\") (descr \"\"))\n",
            uri.display().to_string().replace('\\', "/")
        )
    }

    /// KiCad keeps the last row of a nickname: within one table, after a
    /// nested table's rows, and before them (`LIBRARY_MANAGER::Rows`). Reads
    /// such as `get_symbol_info` try that row's file first, even when the row is
    /// disabled.
    #[test]
    fn the_last_row_of_a_nickname_wins() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.kicad_sym");
        let last = dir.path().join("last.kicad_sym");
        for file in [&first, &last] {
            std::fs::write(file, "(kicad_symbol_lib)\n").unwrap();
        }
        // One nested table per file and state: the cases are built before any
        // runs, so a shared name would leave only the last case's table.
        let nested = |file: &Path, disabled: bool| {
            let stem = file.file_stem().unwrap().to_string_lossy();
            let path = dir.path().join(format!("nested-{stem}-{disabled}"));
            std::fs::write(&path, sym_lib_table(&[("Parts", file, disabled)])).unwrap();
            nested_table_row(&path)
        };
        let direct = |file: &Path, disabled: bool| {
            let table = sym_lib_table(&[("Parts", file, disabled)]);
            table.lines().nth(2).unwrap().to_string() + "\n"
        };
        let table =
            |rows: &[String]| format!("(sym_lib_table\n\t(version 7)\n{})\n", rows.concat());
        // (case, global table, project table, the file KiCad uses or None if disabled)
        let cases: Vec<(&str, String, Option<String>, Option<&Path>)> = vec![
            (
                "global: enabled, then disabled",
                table(&[direct(&first, false), direct(&last, true)]),
                None,
                None,
            ),
            (
                "global: disabled, then enabled",
                table(&[direct(&first, true), direct(&last, false)]),
                None,
                Some(&last),
            ),
            (
                "global: nested enabled, then disabled",
                table(&[nested(&first, false), direct(&last, true)]),
                None,
                None,
            ),
            (
                "global: disabled, then nested enabled",
                table(&[direct(&first, true), nested(&last, false)]),
                None,
                Some(&last),
            ),
            (
                "project: enabled, then disabled",
                table(&[]),
                Some(table(&[direct(&first, false), direct(&last, true)])),
                None,
            ),
            (
                "project: disabled, then enabled",
                table(&[]),
                Some(table(&[direct(&first, true), direct(&last, false)])),
                Some(&last),
            ),
            (
                "project's last over global's last",
                table(&[direct(&last, false), direct(&first, false)]),
                Some(table(&[direct(&first, true), direct(&last, false)])),
                Some(&last),
            ),
        ];
        for (case, global_rows, project_rows, used) in cases {
            let config = tempfile::tempdir().unwrap();
            let global = config.path().join("sym-lib-table");
            std::fs::write(&global, global_rows).unwrap();
            let proj = tempfile::tempdir().unwrap();
            if let Some(rows) = project_rows {
                std::fs::write(proj.path().join("sym-lib-table"), rows).unwrap();
            }
            let src =
                KiCadSymbolSource::with_global_table(Some(proj.path().to_path_buf()), Some(global));
            // In every case the last row read names `last` and the one read
            // just before it names `first`, so a read tries `last`, then `first`.
            assert_eq!(
                src.readable_paths("Parts")[..2],
                [last.clone(), first.clone()],
                "{case}"
            );
            match used {
                Some(file) => {
                    assert_eq!(src.candidates("Parts"), vec![file.to_path_buf()], "{case}");
                    assert!(!src.disabled("Parts"), "{case}");
                    assert_eq!(src.unavailable("Parts"), None, "{case}");
                }
                None => {
                    assert_eq!(src.candidates("Parts"), Vec::<PathBuf>::new(), "{case}");
                    assert!(src.disabled("Parts"), "{case}");
                    assert!(
                        src.unavailable("Parts")
                            .unwrap()
                            .starts_with("disabled in "),
                        "{case}"
                    );
                }
            }
        }
    }

    /// Unticking a row of a nested table KiCad cannot write, such as the stock
    /// table under the install, is stored in `kicad.json`, not in the table
    /// (`LIBRARY_MANAGER::ApplyLibOverrides`). Such an entry decides the row's
    /// state for a read-only table only, and only for the table it names.
    #[test]
    fn kicad_json_overrides_decide_a_read_only_nested_table() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let set_read_only = |path: &Path, read_only: bool| {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(read_only);
            std::fs::set_permissions(path, permissions).unwrap();
        };
        // (case, the stock row's own (disabled), read-only, the override's table, its entry, disabled)
        let cases = [
            (
                "read-only, disabled by kicad.json",
                false,
                true,
                "stock",
                r#"{"disabled": true}"#,
                true,
            ),
            (
                "writable: kicad.json is not read",
                false,
                false,
                "stock",
                r#"{"disabled": true}"#,
                false,
            ),
            (
                "read-only, entry for another table",
                false,
                true,
                "other",
                r#"{"disabled": true}"#,
                false,
            ),
            (
                "read-only, an entry without disabled enables",
                true,
                true,
                "stock",
                r#"{"hidden": true}"#,
                false,
            ),
            (
                "read-only, no entry: the table decides",
                true,
                true,
                "other",
                r#"{"disabled": true}"#,
                true,
            ),
        ];
        for (case, row_disabled, read_only, key, entry, disabled) in cases {
            let config = tempfile::tempdir().unwrap();
            let settings_dir = config.path().join("10.0");
            std::fs::create_dir_all(&settings_dir).unwrap();
            // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
            unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
            let install = tempfile::tempdir().unwrap();
            let device = install.path().join("Device.kicad_sym");
            std::fs::write(&device, "(kicad_symbol_lib)\n").unwrap();
            let stock = install.path().join("sym-lib-table");
            std::fs::write(&stock, sym_lib_table(&[("Device", &device, row_disabled)])).unwrap();
            let other = install.path().join("other-sym-lib-table");
            std::fs::write(&other, sym_lib_table(&[])).unwrap();
            let keyed = if key == "stock" { &stock } else { &other };
            let settings = settings_dir.join("kicad.json");
            std::fs::write(
                &settings,
                format!(
                    r#"{{"libraries": {{"overrides": {{{}: {{"Device": {entry}}}}}}}}}"#,
                    json!(keyed.display().to_string())
                ),
            )
            .unwrap();
            // Passed to the source directly, and kept out of the config
            // directory, which other tests read while this one has it set.
            let global = install.path().join("global-sym-lib-table");
            std::fs::write(
                &global,
                format!(
                    "(sym_lib_table\n\t(version 7)\n{})\n",
                    nested_table_row(&stock)
                ),
            )
            .unwrap();
            set_read_only(&stock, read_only);
            if read_only && std::fs::OpenOptions::new().write(true).open(&stock).is_ok() {
                // A superuser writes a read-only file anyway; nothing to test.
                set_read_only(&stock, false);
                eprintln!("skipped: {case}: the read-only table is still writable");
                continue;
            }

            let src = KiCadSymbolSource::with_global_table(None, Some(global));
            let candidates = src.candidates("Device");
            let reason = src.unavailable("Device");
            set_read_only(&stock, false);
            assert_eq!(src.disabled("Device"), disabled, "{case}");
            if disabled {
                assert_eq!(candidates, Vec::<PathBuf>::new(), "{case}");
                let reason = reason.unwrap();
                assert!(reason.starts_with("disabled in "), "{case}: {reason}");
                if !row_disabled {
                    assert!(
                        reason.starts_with(&format!("disabled in {},", settings.display())),
                        "{case}: {reason}"
                    );
                }
            } else {
                assert_eq!(candidates, vec![device.clone()], "{case}");
                assert_eq!(reason, None, "{case}");
            }
        }
    }

    /// #918: KiCad does not use a library whose row is disabled, and ERC
    /// reports every symbol placed from one. Neither the row nor the install's
    /// copy of the library is offered, and the reason names the table.
    #[test]
    fn a_disabled_global_row_resolves_to_nothing() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let install = tempfile::tempdir().unwrap();
        std::fs::write(
            install.path().join("power.kicad_sym"),
            "(kicad_symbol_lib)\n",
        )
        .unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` for the duration of this test.
        unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", install.path()) };
        let config = tempfile::tempdir().unwrap();
        let global = config.path().join("sym-lib-table");
        let power = install.path().join("power.kicad_sym");
        std::fs::write(&global, sym_lib_table(&[("power", &power, true)])).unwrap();

        let src = KiCadSymbolSource::with_global_table(None, Some(global.clone()));
        assert_eq!(src.candidates("power"), Vec::<PathBuf>::new());
        let reason = src.unavailable("power").unwrap();
        assert!(
            reason.starts_with(&format!("disabled in {},", global.display())),
            "{reason}"
        );
        // Registering cannot enable an existing row, so it is not offered.
        assert!(reason.contains("Enable it in KiCad's"), "{reason}");
        assert!(!reason.contains("register_symbol_library"), "{reason}");
        assert!(!copperpour_schematic_editor::library::library_exists(
            "power", &src
        ));
    }

    /// KiCad's project row shadows the global row of the same nickname, so a
    /// disabled project row hides an enabled global one, and an enabled
    /// project row wins over a disabled global one.
    #[test]
    fn the_project_row_decides_whether_a_nickname_is_enabled() {
        let proj = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let file = proj.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();
        let global = config.path().join("sym-lib-table");
        std::fs::write(&global, sym_lib_table(&[("Parts", &file, false)])).unwrap();
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &file, true)]),
        )
        .unwrap();
        let src = KiCadSymbolSource::with_global_table(
            Some(proj.path().to_path_buf()),
            Some(global.clone()),
        );
        assert_eq!(src.candidates("Parts"), Vec::<PathBuf>::new());
        assert!(
            src.unavailable("Parts")
                .unwrap()
                .starts_with("disabled in ")
        );

        std::fs::write(&global, sym_lib_table(&[("Parts", &file, true)])).unwrap();
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &file, false)]),
        )
        .unwrap();
        let src =
            KiCadSymbolSource::with_global_table(Some(proj.path().to_path_buf()), Some(global));
        assert_eq!(src.candidates("Parts"), vec![file]);
        assert_eq!(src.unavailable("Parts"), None);
    }

    /// A hidden nested table hides its libraries
    /// (`common/libraries/library_manager.cpp`, 10.0.8, `processTable`).
    #[test]
    fn a_hidden_nested_table_hides_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("nested"),
            r#"(sym_lib_table (version 7)
  (lib (name "Inner") (type "KiCad") (uri "/inner.kicad_sym") (options "") (descr "")))"#,
        )
        .unwrap();
        for (mark, hidden) in [(" (hidden)", true), ("", false)] {
            let table = format!(
                r#"(sym_lib_table (version 7)
  (lib (name "Nested") (type "Table") (uri "${{KIPRJMOD}}/nested") (options "") (descr ""){mark}))"#
            );
            let rows = flatten_lib_table(&table, 0, Some(dir.path()));
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0]["hidden"], hidden, "{rows:?}");
        }
    }

    /// #918 on a table KiCad 10.0.8 saved from Manage Symbol Libraries after
    /// unticking `Device`'s Enable box (tests/fixtures/
    /// disabled_symbol_library_kicad10/README.md): `Device` is not used and
    /// the reason says to enable it in KiCad; `Connector`, still enabled, is.
    #[test]
    fn a_kicad_saved_disabled_row_is_not_used() {
        const TABLE: &str = include_str!(
            "../../../../copperpour-core/tests/fixtures/disabled_symbol_library_kicad10/sym-lib-table"
        );
        let rows = parse_lib_table(TABLE);
        let disabled: Vec<(&str, bool)> = rows
            .iter()
            .map(|row| {
                (
                    row["nickname"].as_str().unwrap(),
                    row["disabled"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(disabled, [("Device", true), ("Connector", false)]);

        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let install = tempfile::tempdir().unwrap();
        for lib in ["Device", "Connector"] {
            std::fs::write(
                install.path().join(format!("{lib}.kicad_sym")),
                "(kicad_symbol_lib)\n",
            )
            .unwrap();
        }
        // SAFETY: serialized by `KICAD_ENV_LOCK` for the duration of this test.
        unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", install.path()) };
        let proj = tempfile::tempdir().unwrap();
        let table = proj.path().join("sym-lib-table");
        std::fs::write(&table, TABLE).unwrap();
        let config = tempfile::tempdir().unwrap();
        let global = config.path().join("sym-lib-table");
        std::fs::write(&global, sym_lib_table(&[])).unwrap();

        let src =
            KiCadSymbolSource::with_global_table(Some(proj.path().to_path_buf()), Some(global));
        assert!(src.disabled("Device"));
        assert_eq!(src.candidates("Device"), Vec::<PathBuf>::new());
        let reason = src.unavailable("Device").unwrap();
        assert!(
            reason.starts_with(&format!("disabled in {},", table.display())),
            "{reason}"
        );
        assert!(reason.contains("Enable it in KiCad's"), "{reason}");

        assert!(!src.disabled("Connector"));
        assert_eq!(
            src.candidates("Connector"),
            vec![install.path().join("Connector.kicad_sym")]
        );
        assert_eq!(src.unavailable("Connector"), None);
    }

    /// With a global table present, a nickname neither table lists is not
    /// found in the install either: KiCad would not find it.
    #[test]
    fn with_a_global_table_an_unlisted_nickname_resolves_to_nothing() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let install = tempfile::tempdir().unwrap();
        std::fs::write(
            install.path().join("power.kicad_sym"),
            "(kicad_symbol_lib)\n",
        )
        .unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` for the duration of this test.
        unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", install.path()) };
        let config = tempfile::tempdir().unwrap();
        let global = config.path().join("sym-lib-table");
        let device = install.path().join("Device.kicad_sym");
        std::fs::write(&global, sym_lib_table(&[("Device", &device, false)])).unwrap();

        let src = KiCadSymbolSource::with_global_table(None, Some(global));
        assert_eq!(src.candidates("power"), Vec::<PathBuf>::new());
        let reason = src.unavailable("power").unwrap();
        assert!(
            reason
                .starts_with("not listed in the project's or KiCad's global symbol library table,"),
            "{reason}"
        );
        assert!(
            reason.contains("Register it with register_symbol_library"),
            "{reason}"
        );
    }

    /// A project row replaces the global row of its name entirely: a symbol
    /// the project's library lacks is not taken from the global row's library
    /// (`LIBRARY_MANAGER::Rows` keeps one row per nickname).
    #[test]
    fn a_project_row_shadows_the_global_library_entirely() {
        let proj = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let library = |dir: &Path, symbol: &str| {
            let file = dir.join("parts.kicad_sym");
            std::fs::write(
                &file,
                format!(
                    "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n\t(symbol \"{symbol}\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t\t(property \"Value\" \"{symbol}\" (at 0 0 0))\n\t)\n)\n"
                ),
            )
            .unwrap();
            file
        };
        let project_parts = library(proj.path(), "ONLY_PROJECT");
        let global_parts = library(config.path(), "ONLY_GLOBAL");
        let global = config.path().join("sym-lib-table");
        std::fs::write(&global, sym_lib_table(&[("Parts", &global_parts, false)])).unwrap();
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &project_parts, false)]),
        )
        .unwrap();

        let src =
            KiCadSymbolSource::with_global_table(Some(proj.path().to_path_buf()), Some(global));
        assert_eq!(src.candidates("Parts"), vec![project_parts]);
        assert!(
            copperpour_schematic_editor::library::resolve_lib_symbol("Parts:ONLY_PROJECT", &src)
                .is_some()
        );
        assert_eq!(
            copperpour_schematic_editor::library::resolve_lib_symbol("Parts:ONLY_GLOBAL", &src),
            None
        );
    }

    /// `search_symbols` offers no symbol from a disabled library: placing it
    /// would be refused.
    ///
    /// The search reads the global table under `KICAD_CONFIG_HOME`, which
    /// other tests point at a directory they delete, so the env lock is held
    /// across the await.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn search_skips_a_disabled_library() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let proj = tempfile::tempdir().unwrap();
        let library = |name: &str| {
            let file = proj.path().join(format!("{name}.kicad_sym"));
            std::fs::write(
                &file,
                format!(
                    "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n\t(symbol \"PROBE_{name}\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t\t(property \"Value\" \"PROBE_{name}\" (at 0 0 0))\n\t)\n)\n"
                ),
            )
            .unwrap();
            file
        };
        let (on, off) = (library("On"), library("Off"));
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("On", &on, false), ("Off", &off, true)]),
        )
        .unwrap();
        let result = super::super::search_and_info::handle_search_symbols(
            &json!({"query": "probe_", "project_dir": proj.path()}),
            &super::test_ctx(),
        )
        .await
        .unwrap();
        let text = format!("{:?}", result.content);
        assert!(text.contains("PROBE_On"), "{text}");
        assert!(!text.contains("PROBE_Off"), "{text}");
    }

    /// #1582: `search_symbols` keeps the names it read on its context: a
    /// second call on the same context finds them there, and a library
    /// changed in between is searched as it is now.
    ///
    /// The env lock is held across the awaits, as in
    /// `search_follows_the_project_row_over_the_global_one`, and the global
    /// table is read from an empty KiCad profile.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn search_keeps_symbol_names_between_calls() {
        use copperpour_tool_api::tools::ContextInternals;

        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let config = tempfile::tempdir().unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        let proj = tempfile::tempdir().unwrap();
        let file = proj.path().join("Parts.kicad_sym");
        let write = |symbols: &[&str]| {
            std::fs::write(&file, super::symbol_library(symbols)).unwrap();
        };
        write(&["PROBE_1582_A"]);
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &file, false)]),
        )
        .unwrap();
        let ctx = super::test_ctx();
        let search = || async {
            let result = super::super::search_and_info::handle_search_symbols(
                &json!({"query": "probe_1582", "project_dir": proj.path()}),
                &ctx,
            )
            .await
            .unwrap();
            format!("{:?}", result.content)
        };

        let text = search().await;
        assert!(text.contains("PROBE_1582_A"), "{text}");
        let cache = ctx
            .extension::<super::SymbolNameCache>()
            .expect("search_symbols stores its name cache on the context");
        assert!(cache.holds(&file));

        write(&["PROBE_1582_A", "PROBE_1582_B"]);
        let text = search().await;
        assert!(text.contains("PROBE_1582_B"), "{text}");
        assert!(std::sync::Arc::ptr_eq(
            &cache,
            &ctx.extension::<super::SymbolNameCache>().unwrap()
        ));
    }

    /// `search_symbols` takes the project's row over the global one of the
    /// same name: a disabled project row hides the global library, and an
    /// enabled one replaces it.
    ///
    /// The env lock is held across the awaits on purpose: the awaited search
    /// reads `KICAD_CONFIG_HOME`, and the test's runtime drives no other task
    /// that could wait for the lock.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn search_follows_the_project_row_over_the_global_one() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let proj = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(config.path().join("10.0")).unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        let library = |dir: &Path, symbol: &str| {
            let file = dir.join(format!("{symbol}.kicad_sym"));
            std::fs::write(
                &file,
                format!(
                    "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n\t(symbol \"{symbol}\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t\t(property \"Value\" \"{symbol}\" (at 0 0 0))\n\t)\n)\n"
                ),
            )
            .unwrap();
            file
        };
        let global_parts = library(config.path(), "PROBE_GLOBAL");
        let project_parts = library(proj.path(), "PROBE_PROJECT");
        std::fs::write(
            config.path().join("10.0").join("sym-lib-table"),
            sym_lib_table(&[("Parts", &global_parts, false)]),
        )
        .unwrap();
        async fn search(project: &Path) -> String {
            let result = super::super::search_and_info::handle_search_symbols(
                &json!({"query": "probe_", "project_dir": project}),
                &super::test_ctx(),
            )
            .await
            .unwrap();
            format!("{:?}", result.content)
        }

        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &project_parts, true)]),
        )
        .unwrap();
        let text = search(proj.path()).await;
        assert!(!text.contains("PROBE_GLOBAL"), "{text}");
        assert!(!text.contains("PROBE_PROJECT"), "{text}");

        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Parts", &project_parts, false)]),
        )
        .unwrap();
        let text = search(proj.path()).await;
        assert!(text.contains("PROBE_PROJECT"), "{text}");
        assert!(!text.contains("PROBE_GLOBAL"), "{text}");
    }

    /// Reading a symbol from a disabled library by lib_id still works: only
    /// placing from it is refused, which is what KiCad's ERC reports.
    #[tokio::test]
    async fn a_disabled_library_is_still_read_by_lib_id() {
        let proj = tempfile::tempdir().unwrap();
        let off = proj.path().join("Off.kicad_sym");
        std::fs::write(
            &off,
            "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n\t(symbol \"PROBE\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t\t(property \"Value\" \"PROBE\" (at 0 0 0))\n\t)\n)\n",
        )
        .unwrap();
        std::fs::write(
            proj.path().join("sym-lib-table"),
            sym_lib_table(&[("Off", &off, true)]),
        )
        .unwrap();
        let result = super::super::search_and_info::handle_get_symbol_info(
            &json!({"lib_id": "Off:PROBE", "project_dir": proj.path()}),
            &super::test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(
            super::super::search_and_info::resolve_symbol_lib_path(
                "Off",
                "PROBE",
                Some(proj.path())
            ),
            Some(off.clone())
        );

        let src = KiCadSymbolSource::new(Some(proj.path().to_path_buf()));
        assert_eq!(src.candidates("Off"), Vec::<PathBuf>::new());
    }

    /// The libraries of a disabled nested `(type "Table")` row are left out,
    /// as KiCad leaves them out.
    #[test]
    fn a_disabled_nested_table_contributes_no_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();
        let nested = dir.path().join("nested-sym-lib-table");
        std::fs::write(&nested, sym_lib_table(&[("Parts", &file, false)])).unwrap();
        let outer = |disabled: &str| {
            format!(
                "(sym_lib_table\n\t(version 7)\n\t(lib (name \"KiCad\") (type \"Table\") (uri \"{}\") (options \"\") (descr \"\"){disabled})\n)\n",
                nested.display().to_string().replace('\\', "/")
            )
        };
        let names = |table: &str| {
            flatten_lib_table(table, 0, None)
                .into_iter()
                .map(|lib| lib["nickname"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&outer("")), ["Parts"]);
        assert_eq!(names(&outer(" (disabled)")), Vec::<String>::new());
    }

    /// Reported on #136: a sheet under `<proj>/sheets/` saw no project library,
    /// because the table was looked for beside the sheet rather than at the
    /// project root. `add_hierarchical_sheet` accepts such a `sheet_file`, so
    /// this is reachable through Copperpour alone.
    #[test]
    fn a_sheet_in_a_subdirectory_resolves_against_the_project_table() {
        let proj = tempfile::tempdir().unwrap();
        let file = proj.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();
        let (_, child) = copperpour_tool_api::test_support::native_deep_project(proj.path());
        std::fs::write(
            proj.path().join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"MyLib\") (type \"KiCad\") (uri \"${KIPRJMOD}/parts.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();

        let candidates = KiCadSymbolSource::for_file(&child)
            .unwrap()
            .candidates("MyLib");
        assert!(
            candidates.contains(&file),
            "a sub-sheet must see the project table at the root, got {candidates:?}"
        );
    }

    /// The fallback the walk must not break: a schematic belonging to no
    /// project still resolves against the tables sitting beside it.
    #[test]
    fn a_schematic_with_no_project_falls_back_to_its_own_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();
        std::fs::write(
            dir.path().join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"Loose\") (type \"KiCad\") (uri \"${KIPRJMOD}/parts.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();
        let sch = dir.path().join("loose.kicad_sch");
        std::fs::write(&sch, "(kicad_sch)\n").unwrap();

        let candidates = KiCadSymbolSource::for_file(&sch)
            .unwrap()
            .candidates("Loose");
        assert!(
            candidates.contains(&file),
            "a projectless schematic must still use the table beside it, got {candidates:?}"
        );
    }

    /// The walk is unbounded, so an unrelated `.kicad_pro` in any ancestor used
    /// to capture the search and send every lookup to the wrong `KIPRJMOD`. A
    /// project nested inside another project's folder is the realistic case;
    /// the one that actually bit was a stray `.kicad_pro` in the system temp
    /// directory, which quietly defeated the hermetic fixtures of two tests —
    /// they passed on CI, where temp is clean, and failed on any machine that
    /// had accumulated one.
    ///
    /// A table beside the file is the more specific statement and must win.
    #[test]
    fn a_table_beside_the_file_beats_an_unrelated_project_further_up() {
        let outer = tempfile::tempdir().unwrap();
        // An unrelated project sitting above — the interloper.
        std::fs::write(outer.path().join("Unrelated.kicad_pro"), "{}\n").unwrap();
        std::fs::write(
            outer.path().join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"Shared\") (type \"KiCad\") (uri \"${KIPRJMOD}/wrong.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();

        let inner = outer.path().join("nested");
        std::fs::create_dir(&inner).unwrap();
        let want = inner.join("right.kicad_sym");
        std::fs::write(&want, "(kicad_symbol_lib)\n").unwrap();
        std::fs::write(
            inner.join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"Shared\") (type \"KiCad\") (uri \"${KIPRJMOD}/right.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();
        let sch = inner.join("nested.kicad_sch");
        std::fs::write(&sch, "(kicad_sch)\n").unwrap();

        let candidates = KiCadSymbolSource::for_file(&sch)
            .unwrap()
            .candidates("Shared");
        assert!(
            candidates.contains(&want),
            "the table beside the schematic must win, got {candidates:?}"
        );
        assert!(
            !candidates.contains(&outer.path().join("wrong.kicad_sym")),
            "the outer project's table must not be consulted, got {candidates:?}"
        );
    }

    /// `Path::new("board.kicad_sch").parent()` is `Some("")`, not `None`. The
    /// walk must leave that as-is so a bare relative path keeps resolving
    /// against the working directory. The ancestors are scanned from a fresh
    /// directory, not cargo's cwd, whose ancestors may hold a project (#558).
    #[test]
    fn a_bare_relative_schematic_keeps_an_empty_project_dir() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd_path = cwd.path().to_path_buf();
        assert_eq!(
            project_root_for_from(Path::new("board.kicad_sch"), || Ok(cwd_path)).unwrap(),
            Some(PathBuf::new())
        );
    }

    /// A project above the working directory is a candidate owner of a bare
    /// relative schematic; unable to prove it owns it, the walk refuses.
    #[test]
    fn a_project_above_the_working_directory_makes_a_bare_relative_schematic_conflict() {
        let outer = tempfile::tempdir().unwrap();
        std::fs::write(outer.path().join("x.kicad_pro"), "{}").unwrap();
        let cwd_path = outer.path().join("checkout");
        std::fs::create_dir(&cwd_path).unwrap();
        let result = project_root_for_from(Path::new("board.kicad_sch"), || Ok(cwd_path));
        assert!(
            matches!(
                result,
                Err(crate::tools::SchematicTargetError::ProjectConflict { .. })
            ),
            "got {result:?}"
        );
    }

    #[test]
    fn project_scoped_registration_writes_a_portable_uri() {
        let proj = tempfile::tempdir().unwrap();
        let lib = proj.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let file = lib.join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        assert_eq!(
            project_relative_uri(&file, proj.path()),
            "${KIPRJMOD}/lib/parts.kicad_sym"
        );
    }

    /// `Path::new("board.kicad_pro").parent()` is `Some("")`, and
    /// `strip_prefix("")` returns the whole path — which would emit
    /// `${KIPRJMOD}//abs/path`, resolving nowhere on read.
    #[test]
    fn an_empty_table_dir_does_not_produce_a_rooted_kiprjmod_uri() {
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        let uri = project_relative_uri(&file, Path::new(""));
        assert!(
            !uri.contains("KIPRJMOD"),
            "empty project dir must fall back to an absolute uri: {uri}"
        );
        assert_eq!(uri, portable_uri(&file));
    }

    /// A library outside the project keeps an absolute URI, but still written
    /// with forward slashes — a backslash URI does not survive the project
    /// being opened on Linux or macOS.
    #[test]
    fn a_library_outside_the_project_stays_absolute_with_forward_slashes() {
        let proj = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        let uri = project_relative_uri(&file, proj.path());
        assert!(!uri.contains("KIPRJMOD"), "outside the project: {uri}");
        assert!(!uri.contains('\\'), "uri must be slash-separated: {uri}");
    }

    /// Global scope is never relativized, and never carries the Windows
    /// verbatim prefix or backslashes.
    #[test]
    fn global_scope_writes_a_plain_forward_slash_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        let (table, uri) = lib_table_target(
            "global",
            None,
            &file,
            Some(PathBuf::from("/cfg/sym-lib-table")),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("global scope needs no project");

        assert_eq!(table, PathBuf::from("/cfg/sym-lib-table"));
        assert!(!uri.contains("KIPRJMOD"), "global is never relative: {uri}");
        assert!(!uri.starts_with(r"\\?\"), "verbatim prefix leaked: {uri}");
        assert!(!uri.contains('\\'), "uri must be slash-separated: {uri}");
    }

    /// Global scope must keep its portable URI even when the caller passes
    /// `project` (which the unregister preflight accepts): the refactor that
    /// shared the resolution with `unregister_*` once relativized the URI
    /// there, and KiCad does not expand `${KIPRJMOD}` in a global table.
    #[test]
    fn global_scope_keeps_a_portable_uri_even_with_a_project_argument() {
        let proj = tempfile::tempdir().unwrap();
        let file = proj.path().join("parts.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();
        let project = proj.path().join("board.kicad_pro");

        let (table, uri) = lib_table_target(
            "global",
            project.to_str(),
            &file,
            Some(PathBuf::from("/cfg/sym-lib-table")),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("global scope ignores the project for the URI");

        assert_eq!(table, PathBuf::from("/cfg/sym-lib-table"));
        assert_eq!(uri, portable_uri(&file), "global is never relative: {uri}");
    }

    /// Registering a library before it exists on disk is normal — the file is
    /// often created by the very next call. `canonicalize` fails for a path
    /// that is not there yet, so without a lexical fallback the URI silently
    /// came out absolute and the project stopped being portable.
    #[test]
    fn a_library_not_yet_on_disk_still_gets_a_portable_uri() {
        let proj = tempfile::tempdir().unwrap();
        let file = proj.path().join("lib").join("not-created-yet.kicad_sym");

        assert_eq!(
            project_relative_uri(&file, proj.path()),
            "${KIPRJMOD}/lib/not-created-yet.kicad_sym"
        );
    }

    /// Both registrars share one target helper, so footprints get the same
    /// portable URI and the same empty-parent guard as symbols.
    /// The report: passing the project *directory* resolved one level above it,
    /// so the table landed where KiCad never looks and the call still said
    /// `inserted`.
    #[test]
    fn a_project_directory_resolves_to_its_own_table() {
        let parent = tempfile::tempdir().unwrap();
        let proj = parent.path().join("board");
        std::fs::create_dir_all(proj.join("lib")).unwrap();
        let sym = proj.join("lib/parts.kicad_sym");
        std::fs::write(&sym, "(kicad_symbol_lib)\n").unwrap();

        let (table, uri) = lib_table_target(
            "project",
            proj.to_str(),
            &sym,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("a project directory is a usable project argument");

        assert_eq!(table, proj.join("sym-lib-table"));
        assert_ne!(
            table,
            parent.path().join("sym-lib-table"),
            "the table must not land above the project"
        );
        assert_eq!(uri, "${KIPRJMOD}/lib/parts.kicad_sym");
    }

    /// Both spellings of the same project must name the same table, or a caller
    /// gets a different answer depending on which one it happened to pass.
    #[test]
    fn a_project_file_and_its_directory_agree() {
        let proj = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(proj.path().join("lib")).unwrap();
        let sym = proj.path().join("lib/parts.kicad_sym");
        std::fs::write(&sym, "(kicad_symbol_lib)\n").unwrap();
        let proj_file = proj.path().join("board.kicad_pro");
        std::fs::write(&proj_file, "{}\n").unwrap();

        let from_file = lib_table_target(
            "project",
            proj_file.to_str(),
            &sym,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("project file");
        let from_dir = lib_table_target(
            "project",
            proj.path().to_str(),
            &sym,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("project directory");

        assert_eq!(from_file, from_dir);
    }

    /// The follow-on failure in the report: with both projects resolving to the
    /// same stray table, registering a nickname for the second one came back
    /// `unchanged` because the handler was reading the first one's entry.
    #[test]
    fn two_projects_under_one_parent_get_separate_tables() {
        let parent = tempfile::tempdir().unwrap();
        let one = parent.path().join("alpha");
        let two = parent.path().join("beta");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let lib = parent.path().join("shared.kicad_sym");
        std::fs::write(&lib, "(kicad_symbol_lib)\n").unwrap();

        let (table_one, _) = lib_table_target(
            "project",
            one.to_str(),
            &lib,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("first project");
        let (table_two, _) = lib_table_target(
            "project",
            two.to_str(),
            &lib,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("second project");

        assert_ne!(
            table_one, table_two,
            "two projects must not share one table"
        );
        assert_eq!(table_one, one.join("sym-lib-table"));
        assert_eq!(table_two, two.join("sym-lib-table"));
    }

    /// A path that is neither a directory nor recognisable as a file is refused
    /// rather than resolved to its parent — guessing is what produced the stray
    /// table in the first place.
    #[test]
    fn an_unusable_project_argument_is_refused() {
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("no-such-project");
        let lib = parent.path().join("parts.kicad_sym");
        std::fs::write(&lib, "(kicad_symbol_lib)\n").unwrap();

        let result = lib_table_target(
            "project",
            missing.to_str(),
            &lib,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        );

        assert!(
            result.is_err(),
            "a path that names nothing must not resolve"
        );
        assert!(
            !parent.path().join("sym-lib-table").exists(),
            "nothing may be written above the project"
        );
    }

    /// A `.kicad_pro` that does not exist yet still resolves — the project file
    /// is often written by the very next call.
    #[test]
    fn a_project_file_not_yet_on_disk_still_resolves() {
        let proj = tempfile::tempdir().unwrap();
        let lib = proj.path().join("parts.kicad_sym");
        std::fs::write(&lib, "(kicad_symbol_lib)\n").unwrap();
        let not_yet = proj.path().join("board.kicad_pro");

        let (table, _) = lib_table_target(
            "project",
            not_yet.to_str(),
            &lib,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("a .kicad_pro path resolves whether or not it exists yet");

        assert_eq!(table, proj.path().join("sym-lib-table"));
    }

    /// The footprint registrar shares `lib_table_target`, so the directory form
    /// has to reach it too.
    #[test]
    fn the_footprint_registrar_takes_a_project_directory_as_well() {
        let parent = tempfile::tempdir().unwrap();
        let proj = parent.path().join("board");
        std::fs::create_dir_all(proj.join("lib/parts.pretty")).unwrap();
        let fp = proj.join("lib/parts.pretty");

        let (table, uri) = lib_table_target(
            "project",
            proj.to_str(),
            &fp,
            global_fp_lib_table(),
            "fp-lib-table",
            "register_footprint_library",
        )
        .expect("footprint target");

        assert_eq!(table, proj.join("fp-lib-table"));
        assert_eq!(uri, "${KIPRJMOD}/lib/parts.pretty");
    }

    #[test]
    fn both_registrars_agree_on_the_project_table_target() {
        let proj = tempfile::tempdir().unwrap();
        let lib = proj.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let sym = lib.join("parts.kicad_sym");
        std::fs::write(&sym, "(kicad_symbol_lib)\n").unwrap();
        let fp = lib.join("parts.pretty");
        std::fs::create_dir_all(&fp).unwrap();

        let proj_file = proj.path().join("board.kicad_pro");
        let proj_arg = proj_file.to_str();

        let (sym_table, sym_uri) = lib_table_target(
            "project",
            proj_arg,
            &sym,
            global_sym_lib_table(),
            "sym-lib-table",
            "register_symbol_library",
        )
        .expect("symbol target");
        let (fp_table, fp_uri) = lib_table_target(
            "project",
            proj_arg,
            &fp,
            global_fp_lib_table(),
            "fp-lib-table",
            "register_footprint_library",
        )
        .expect("footprint target");

        assert_eq!(sym_uri, "${KIPRJMOD}/lib/parts.kicad_sym");
        assert_eq!(fp_uri, "${KIPRJMOD}/lib/parts.pretty");
        assert_eq!(sym_table, proj.path().join("sym-lib-table"));
        assert_eq!(fp_table, proj.path().join("fp-lib-table"));
    }

    #[test]
    fn a_library_outside_the_project_keeps_its_absolute_uri() {
        let proj = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("shared.kicad_sym");
        std::fs::write(&file, "(kicad_symbol_lib)\n").unwrap();

        let uri = project_relative_uri(&file, proj.path());
        assert!(
            !uri.contains("KIPRJMOD"),
            "nothing portable to say about an out-of-project library: {uri}"
        );
    }
}

mod structured_error_kind_tests {
    use super::*;
    use crate::tools::library::symbol_ops::handle_create_symbol;

    /// #1291: a library nested deeper than the parser reads is refused, not a
    /// stack overflow that ends the server, and as `malformed_file`: an
    /// expected refusal, so no bug report is captured (only `handler_error`
    /// and `mutation_outcome_uncertain` are, `ToolFailureCapture::allows`).
    #[tokio::test]
    async fn get_symbol_info_refuses_a_library_nested_too_deep_as_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let depth = 100_000;
        let body = format!(
            "(kicad_symbol_lib (version 20251024) (symbol \"A\" {}{}))",
            "(x ".repeat(depth),
            ")".repeat(depth)
        );
        let project = write_project_sym_lib(&tmp, "deep", &body);
        let (is_err, body) = served_call(
            "get_symbol_info",
            json!({ "lib_id": "deep:A", "project_dir": project.to_string_lossy() }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert!(body.get("pending_reports").is_none(), "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Cannot parse symbol library 'deep'"),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("nested deeper than 256 levels"),
            "{body}"
        );
    }

    /// #1291: `list_symbols_in_library` refuses a library it cannot parse,
    /// here one nested too deep, as `malformed_file`, without a bug report.
    #[tokio::test]
    async fn list_symbols_in_library_refuses_a_library_nested_too_deep_as_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let depth = 100_000;
        let lib = tmp.path().join("deep.kicad_sym");
        std::fs::write(
            &lib,
            format!(
                "(kicad_symbol_lib (version 20251024) (symbol \"A\" {}{}))",
                "(x ".repeat(depth),
                ")".repeat(depth)
            ),
        )
        .unwrap();
        let (is_err, body) = served_call(
            "list_symbols_in_library",
            json!({ "library_path": lib.to_string_lossy() }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert!(body.get("pending_reports").is_none(), "{body}");
        let message = body["message"].as_str().unwrap_or("");
        assert!(message.contains("Cannot parse symbol library"), "{body}");
        assert!(message.contains("nested deeper than 256 levels"), "{body}");
    }

    #[tokio::test]
    async fn list_library_footprints_types_missing_and_non_directory_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("absent.pretty");
        let (is_err, body) = served_call(
            "list_library_footprints",
            json!({ "library_path": missing.to_str().unwrap() }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert!(
            !body["error"]["absolute_path"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Not a directory:"),
            "{body}"
        );

        let file = tmp.path().join("not_a_dir.txt");
        std::fs::write(&file, "x").unwrap();
        let (is_err, body) = served_call(
            "list_library_footprints",
            json!({ "library_path": file.to_str().unwrap() }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "library_path", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Not a directory:"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn get_footprint_info_types_resolution_and_malformed_pad_refusals() {
        let tmp = tempfile::tempdir().unwrap();

        // Missing filesystem path -> file_not_found with populated absolute_path.
        let missing = tmp.path().join("absent.kicad_mod");
        let (is_err, body) = served_call(
            "get_footprint_info",
            json!({ "footprint_path": missing.to_str().unwrap() }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert!(
            !body["error"]["absolute_path"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "{body}"
        );

        // Unresolved Library:Footprint -> file_not_found without fabricating <cwd>/<lib_id>.
        let (is_err, body) = served_call(
            "get_footprint_info",
            json!({ "footprint_path": "NoSuchLib741:MissingFp" }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], "NoSuchLib741:MissingFp", "{body}");
        assert_eq!(body["error"]["absolute_path"], "", "{body}");

        // Malformed pads under include_pads -> malformed_file for all three pad checks.
        let cases = [
            (
                "missing_at.kicad_mod",
                "(footprint \"Bad\" (layer \"F.Cu\") (pad \"1\" smd rect (size 1 1) (layers \"F.Cu\")))\n",
                "no readable footprint-local position",
            ),
            (
                "invalid_at.kicad_mod",
                "(footprint \"Bad\" (layer \"F.Cu\") (pad \"1\" smd rect (at bad 0) (size 1 1) (layers \"F.Cu\")))\n",
                "invalid footprint-local position",
            ),
            (
                "unreadable_pad.kicad_mod",
                "(footprint \"Bad\" (layer \"F.Cu\") (pad (nested) smd rect (at 0 0) (size 1 1) (layers \"F.Cu\")))\n",
                "Could not read pad",
            ),
        ];
        for (filename, content, needle) in cases {
            let fp = tmp.path().join(filename);
            std::fs::write(&fp, content).unwrap();
            let (is_err, body) = served_call(
                "get_footprint_info",
                json!({
                    "footprint_path": fp.to_str().unwrap(),
                    "include_pads": true
                }),
            )
            .await;
            assert!(is_err, "{filename}: {body}");
            assert_eq!(
                body["error"]["kind"], "malformed_file",
                "{filename}: {body}"
            );
            assert!(
                body["message"].as_str().unwrap_or("").contains(needle),
                "{filename}: {body}"
            );
        }
    }

    #[tokio::test]
    async fn get_symbol_info_types_lib_id_and_missing_symbol_refusals() {
        let tmp = tempfile::tempdir().unwrap();

        // Malformed lib_id (no colon) -> invalid_argument on lib_id.
        let (is_err, body) = served_call("get_symbol_info", json!({ "lib_id": "DeviceR" })).await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "lib_id", "{body}");

        // Unresolved library -> file_not_found without fabricated absolute_path.
        let (is_err, body) = served_call(
            "get_symbol_info",
            json!({ "lib_id": "NoSuchSymLib741:MissingPart" }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(
            body["error"]["path"], "NoSuchSymLib741:MissingPart",
            "{body}"
        );
        assert_eq!(body["error"]["absolute_path"], "", "{body}");

        // Existing library file with missing symbol -> invalid_argument on symbol_name.
        let sym_lib = tmp.path().join("House.kicad_sym");
        std::fs::write(
            &sym_lib,
            "(kicad_symbol_lib (version 20231120) (generator \"kicad_symbol_editor\")\n  (symbol \"RealPart\")\n)\n",
        )
        .unwrap();
        let (is_err, body) = served_call(
            "get_symbol_info",
            json!({
                "library_path": sym_lib.to_str().unwrap(),
                "symbol_name": "AbsentPart"
            }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "symbol_name", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or("")
                .contains("Symbol 'AbsentPart' not found in library"),
            "{body}"
        );

        // Same missing symbol via lib_id + project sym-lib-table -> invalid_argument on lib_id.
        std::fs::write(
            tmp.path().join("sym-lib-table"),
            format!(
                "(sym_lib_table\n  (version 7)\n  (lib (name \"House741\")(type \"KiCad\")(uri \"{}\")(options \"\")(descr \"\"))\n)\n",
                portable_uri(&sym_lib)
            ),
        )
        .unwrap();
        let (is_err, body) = served_call(
            "get_symbol_info",
            json!({
                "lib_id": "House741:AbsentPart",
                "project_dir": tmp.path().to_str().unwrap()
            }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "lib_id", "{body}");
    }

    #[tokio::test]
    async fn create_symbol_types_graphics_and_unit_build_refusals() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("custom.kicad_sym");
        let lib_str = lib.to_str().unwrap();

        // 1. Top-level graphics combined with units -> invalid_argument on graphics.
        let (is_err, body) = served_call(
            "create_symbol",
            json!({
                "library_path": lib_str,
                "name": "DualBad",
                "reference_prefix": "U",
                "graphics": [],
                "units": [{ "pins": [{ "number": "1", "name": "A", "type": "passive" }] }]
            }),
        )
        .await;
        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "graphics", "{body}");
        assert!(!lib.exists(), "refusal must not create the library file");

        // 2. Direct handler checks for guards that JSON schema rejects earlier at dispatch
        //    (bad pin electrical types, invalid graphics primitives, and non-array graphics).
        for (args, expected_field) in [
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadSingleGfx",
                    "reference_prefix": "U",
                    "pins": [{ "number": "1", "name": "A", "type": "passive", "x": -2.54, "y": 0.0 }],
                    "graphics": [{
                        "type": "line",
                        "start": { "x": 0.0, "y": 0.0 },
                        "end": { "x": 2.54, "y": 0.0 },
                        "stroke_width_mm": 0.254,
                        "fill": "solid"
                    }]
                }),
                "graphics",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadMultiGfx",
                    "reference_prefix": "U",
                    "units": [
                        { "pins": [{ "number": "1", "name": "A", "type": "passive" }] },
                        {
                            "pins": [{ "number": "2", "name": "B", "type": "passive", "x": 0.0, "y": 0.0 }],
                            "graphics": [{
                                "type": "line",
                                "start": { "x": 0.0, "y": 0.0 },
                                "end": { "x": 2.54, "y": 0.0 },
                                "stroke_width_mm": 0.254,
                                "fill": "solid"
                            }]
                        }
                    ]
                }),
                "units[1].graphics",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadPinType",
                    "reference_prefix": "U",
                    "pins": [{ "number": "1", "name": "NC", "type": "not_connected" }]
                }),
                "pins",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadSplitSignal",
                    "reference_prefix": "U",
                    "glyph": "opamp",
                    "pins": [
                        { "number": "1", "name": "IN+", "type": "not_connected" },
                        { "number": "4", "name": "V+", "type": "power_in" }
                    ]
                }),
                "pins",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadMultiPin",
                    "reference_prefix": "U",
                    "units": [
                        { "pins": [{ "number": "1", "name": "A", "type": "passive" }] },
                        { "pins": [{ "number": "2", "name": "B", "type": "not_connected" }] }
                    ]
                }),
                "units[1].pins",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadPowerPin",
                    "reference_prefix": "U",
                    "units": [
                        { "pins": [{ "number": "1", "name": "A", "type": "passive" }] }
                    ],
                    "power_pins": [{ "number": "8", "name": "VCC", "type": "not_connected", "x": 0.0, "y": 5.08 }]
                }),
                "power_pins",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadTopGfxType",
                    "reference_prefix": "U",
                    "pins": [{ "number": "1", "name": "A", "type": "passive" }],
                    "graphics": "not-an-array"
                }),
                "graphics",
            ),
            (
                json!({
                    "library_path": lib_str,
                    "name": "BadUnitGfxType",
                    "reference_prefix": "U",
                    "units": [
                        { "pins": [{ "number": "1", "name": "A", "type": "passive" }] },
                        { "pins": [{ "number": "2", "name": "B", "type": "passive" }], "graphics": "bad" }
                    ]
                }),
                "units[1].graphics",
            ),
        ] {
            let res = handle_create_symbol(&args, &test_ctx()).await.unwrap();
            assert!(res.is_error);
            let out: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
            assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
            assert_eq!(out["error"]["field"], expected_field, "{out}");
        }
        assert!(
            !lib.exists(),
            "no refused create_symbol call may create the file"
        );
    }

    #[tokio::test]
    async fn lib_table_list_and_register_tools_type_refusals() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("board.kicad_pro");
        std::fs::write(&proj, "{}\n").unwrap();

        // Directory in place of project fp-lib-table and sym-lib-table -> file_not_found.
        std::fs::create_dir(tmp.path().join("fp-lib-table")).unwrap();
        std::fs::create_dir(tmp.path().join("sym-lib-table")).unwrap();
        for tool in ["list_footprint_libraries", "list_symbol_libraries"] {
            let (is_err, body) = served_call(
                tool,
                json!({ "scope": "project", "project": proj.to_str().unwrap() }),
            )
            .await;
            assert!(is_err, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Cannot read lib-table"),
                "{tool}: {body}"
            );
        }

        // register_* with missing or unusable project -> invalid_argument on project.
        let missing_proj = tmp.path().join("no-such-project");
        for (tool, lib_path) in [
            ("register_footprint_library", tmp.path().join("x.pretty")),
            ("register_symbol_library", tmp.path().join("x.kicad_sym")),
        ] {
            let (is_err, body) = served_call(
                tool,
                json!({
                    "library_path": lib_path.to_str().unwrap(),
                    "nickname": "House",
                    "scope": "project"
                }),
            )
            .await;
            assert!(is_err, "{tool} missing project: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], "project", "{tool}: {body}");

            let (is_err, body) = served_call(
                tool,
                json!({
                    "library_path": lib_path.to_str().unwrap(),
                    "nickname": "House",
                    "scope": "project",
                    "project": missing_proj.to_str().unwrap()
                }),
            )
            .await;
            assert!(is_err, "{tool} unusable project: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], "project", "{tool}: {body}");
        }
    }
}

mod unregister_tests {
    //! `unregister_footprint_library` / `unregister_symbol_library` (#73): the
    //! inverse of the registrars. A removal distinguishes `removed` from
    //! `unchanged`, refuses before writing while the project's saved schematic
    //! or board still references the nickname, and writes through the same
    //! revision-checked path as registration.

    use super::*;

    /// The KiCad-written placement fixture project (schematic + board +
    /// project file), copied into a temp dir so tests never touch the
    /// fixture. Its symbols and footprints carry the stock nicknames the
    /// reference preflight has to catch.
    struct PlacementProject {
        _dir: tempfile::TempDir,
        project: PathBuf,
        board: PathBuf,
    }

    impl PlacementProject {
        fn copy() -> Self {
            const FIXTURE_DIR: &str = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-sexp/tests/fixtures/placement"
            );
            let dir = tempfile::tempdir().unwrap();
            let mut project = PlacementProject {
                _dir: dir,
                project: PathBuf::new(),
                board: PathBuf::new(),
            };
            for (field, extension) in [
                ("project", "kicad_pro"),
                ("board", "kicad_pcb"),
                ("schematic", "kicad_sch"),
            ] {
                let destination = project
                    ._dir
                    .path()
                    .join(format!("placement_fixture.{extension}"));
                std::fs::copy(
                    Path::new(FIXTURE_DIR).join(format!("placement_fixture.{extension}")),
                    &destination,
                )
                .unwrap();
                match field {
                    "project" => project.project = destination,
                    "board" => project.board = destination,
                    _ => {}
                }
            }
            project
        }

        fn write_sym_table(&self, nickname: &str) -> PathBuf {
            let table = self.project.parent().unwrap().join("sym-lib-table");
            std::fs::write(
                &table,
                format!(
                    "(sym_lib_table\n  (version 7)\n  (lib (name \"{nickname}\") (type \"KiCad\") (uri \"/tmp/{nickname}.kicad_sym\") (options \"\") (descr \"\"))\n)\n"
                ),
            )
            .unwrap();
            table
        }

        fn write_fp_table(&self, nickname: &str) -> PathBuf {
            let table = self.project.parent().unwrap().join("fp-lib-table");
            std::fs::write(
                &table,
                format!(
                    "(fp_lib_table\n  (version 7)\n  (lib (name \"{nickname}\") (type \"KiCad\") (uri \"/tmp/{nickname}.pretty\") (options \"\") (descr \"\"))\n)\n"
                ),
            )
            .unwrap();
            table
        }
    }

    #[tokio::test]
    async fn unregister_removes_an_entry_and_leaves_the_rest_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("fp-lib-table");
        std::fs::write(
            &table,
            kicad_style_table(
                "fp_lib_table",
                &[
                    ("One", "KiCad", "/one"),
                    ("Two", "KiCad", "/two"),
                    ("Three", "KiCad", "/three"),
                ],
            ),
        )
        .unwrap();

        let result = handle_unregister_footprint_library(
            &json!({ "nickname": "Two", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["state"], "removed", "{out}");
        assert_eq!(out["nickname"], "Two");

        let written = std::fs::read_to_string(&table).unwrap();
        assert_eq!(
            parse_lib_table(&written)
                .iter()
                .filter_map(|l| l["nickname"].as_str())
                .collect::<Vec<_>>(),
            vec!["One", "Three"],
            "the other entries must survive in order:\n{written}"
        );
        assert!(
            !written.contains("\r\n\r\n") && !written.contains("\n\n"),
            "removing the middle entry must not leave a blank line:\n{written:?}"
        );
    }

    #[tokio::test]
    async fn unregister_reports_unchanged_for_an_absent_nickname() {
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("sym-lib-table");
        let original = kicad_style_table("sym_lib_table", &[("Kept", "KiCad", "/kept.kicad_sym")]);
        std::fs::write(&table, &original).unwrap();

        let result = handle_unregister_symbol_library(
            &json!({ "nickname": "Absent", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["state"], "unchanged", "{out}");
        assert_eq!(
            std::fs::read_to_string(&table).unwrap(),
            original,
            "an absent nickname must not rewrite the table"
        );
    }

    #[tokio::test]
    async fn unregister_writes_nothing_when_the_table_is_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("fp-lib-table");

        let result = handle_unregister_footprint_library(
            &json!({ "nickname": "Parts", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["state"], "unchanged", "{out}");
        assert!(
            !table.exists(),
            "unregistering from a missing table must not create it"
        );
    }

    #[tokio::test]
    async fn unregister_rejects_duplicate_nicknames_without_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("fp-lib-table");
        let duplicate = "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/one\") (options \"\") (descr \"\"))\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/two\") (options \"\") (descr \"\"))\n)\n";
        std::fs::write(&table, duplicate).unwrap();

        let result = handle_unregister_footprint_library(
            &json!({ "nickname": "Parts", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .expect("a malformed table is a tool error, not a transport error");

        assert!(result.is_error);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
        assert_eq!(out["error"]["field"], "nickname", "{out}");
        assert_eq!(std::fs::read_to_string(&table).unwrap(), duplicate);
    }

    #[tokio::test]
    async fn unregister_rejects_a_malformed_table_without_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("sym-lib-table");
        let malformed = "(sym_lib_table\n  (version 7)\n  (lib (name \"Parts\")\n";
        std::fs::write(&table, malformed).unwrap();

        let result = handle_unregister_symbol_library(
            &json!({ "nickname": "Parts", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .expect("a malformed table is a tool error, not a transport error");

        assert!(result.is_error);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
        assert_eq!(out["error"]["field"], "table", "{out}");
        assert_eq!(std::fs::read_to_string(&table).unwrap(), malformed);
    }

    #[tokio::test]
    async fn unregister_repairs_a_wrong_root_while_removing() {
        // A sym-lib-table an older build wrote with an fp_lib_table root is
        // skipped by KiCad wholesale; the removal repairs the root the same
        // way registration does, so the surviving table becomes readable.
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("sym-lib-table");
        std::fs::write(
            &table,
            "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/parts.kicad_sym\") (options \"\") (descr \"\"))\n  (lib (name \"Kept\") (type \"KiCad\") (uri \"/kept.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();

        let result = handle_unregister_symbol_library(
            &json!({ "nickname": "Parts", "scope": "project", "project": tmp.path() }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["state"], "removed", "{out}");
        assert_eq!(out["repaired_table_root"], true, "{out}");
        let written = std::fs::read_to_string(&table).unwrap();
        assert!(written.starts_with("(sym_lib_table"), "{written}");
        assert_eq!(
            parse_lib_table(&written)
                .iter()
                .filter_map(|l| l["nickname"].as_str())
                .collect::<Vec<_>>(),
            vec!["Kept"],
            "{written}"
        );
    }

    #[tokio::test]
    async fn unregister_symbol_library_refuses_while_the_schematic_places_it() {
        // The issue's safety check, against a KiCad-resaved schematic: the
        // placement fixture places Device:C, Device:R and friends, so a
        // project table entry named "Device" must be refused with the
        // affected references, and nothing may be written.
        let project = PlacementProject::copy();
        let table = project.write_sym_table("Device");
        let table_before = std::fs::read_to_string(&table).unwrap();

        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({
                "nickname": "Device",
                "scope": "project",
                "project": project.project.to_str().unwrap()
            }),
        )
        .await;

        assert!(is_err, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(
            body["error"]["operation"], "unregister_symbol_library",
            "{body}"
        );
        let reasons: Vec<&str> = body["error"]["reasons"]
            .as_array()
            .expect("reasons list")
            .iter()
            .filter_map(|r| r.as_str())
            .collect();
        assert!(
            reasons
                .iter()
                .any(|r| r.contains("placement_fixture.kicad_sch") && r.contains("Device:C")),
            "the schematic's references must be named: {reasons:?}"
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.contains("Device:R") && r.contains("Device:C")),
            "every affected lib id is listed: {reasons:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&table).unwrap(),
            table_before,
            "a refused removal must not touch the table"
        );
    }

    #[tokio::test]
    async fn unregister_footprint_library_refuses_while_the_board_places_it() {
        let project = PlacementProject::copy();
        let table = project.write_fp_table("Capacitor_SMD");
        let table_before = std::fs::read_to_string(&table).unwrap();
        let board_before = std::fs::read_to_string(&project.board).unwrap();

        let result = handle_unregister_footprint_library(
            &json!({
                "nickname": "Capacitor_SMD",
                "scope": "project",
                "project": project.project.to_str().unwrap()
            }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{:?}", result.content);
        let out: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(out["error"]["kind"], "plan_blocked", "{out}");
        let reasons = out["error"]["reasons"].as_array().unwrap();
        assert!(
            reasons.iter().any(
                |r| r.as_str().unwrap().contains("placement_fixture.kicad_pcb")
                    && r.as_str()
                        .unwrap()
                        .contains("Capacitor_SMD:C_0402_1005Metric")
            ),
            "the board's references must be named: {reasons:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&table).unwrap(),
            table_before,
            "a refused removal must not touch the table"
        );
        assert_eq!(
            std::fs::read_to_string(&project.board).unwrap(),
            board_before,
            "a refused removal must not touch the board"
        );
    }

    #[tokio::test]
    async fn unregister_round_trips_through_served_dispatch() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("board.kicad_pro");
        std::fs::write(&project, "{}\n").unwrap();

        let (is_err, body) = served_call(
            "register_symbol_library",
            json!({
                "library_path": tmp.path().join("Parts.kicad_sym").to_str().unwrap(),
                "nickname": "Parts",
                "scope": "project",
                "project": project.to_str().unwrap()
            }),
        )
        .await;
        assert!(!is_err, "{body}");

        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({ "nickname": "Parts", "scope": "project", "project": project.to_str().unwrap() }),
        )
        .await;
        assert!(!is_err, "{body}");
        assert_eq!(body["state"], "removed", "{body}");
        assert_eq!(body["scope"], "project", "{body}");

        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({ "nickname": "Parts", "scope": "project", "project": project.to_str().unwrap() }),
        )
        .await;
        assert!(!is_err, "{body}");
        assert_eq!(body["state"], "unchanged", "{body}");

        let (is_err, body) = served_call(
            "list_symbol_libraries",
            json!({ "scope": "project", "project": project.to_str().unwrap() }),
        )
        .await;
        assert!(!is_err, "{body}");
        assert_eq!(body["count"], 0, "{body}");
    }

    #[tokio::test]
    async fn stale_table_source_is_rejected_by_a_removal_too() {
        // The removal write is the registrars' revision-checked persist: a
        // table changed between the read and the write must conflict and
        // keep the newer content, never the plan's stale replacement.
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("fp-lib-table");
        let original = "(fp_lib_table\n  (version 7)\n  (lib (name \"Parts\") (type \"KiCad\") (uri \"/parts\") (options \"\") (descr \"\"))\n)\n";
        std::fs::write(&table, original).unwrap();
        let plan = plan_lib_table_removal(&table, "Parts")
            .await
            .unwrap()
            .unwrap()
            .expect("the entry exists in the table the plan read");

        let newer = "(fp_lib_table\n  (version 7)\n  (lib (name \"Other\") (type \"KiCad\") (uri \"/other\") (options \"\") (descr \"\"))\n)\n";
        std::fs::write(&table, newer).unwrap();

        let error = persist_lib_table_removal(plan, &table)
            .expect_err("a stale expected table must conflict");
        assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(&table).unwrap(), newer);
    }

    #[tokio::test]
    async fn unregister_refuses_a_missing_project_for_project_scope() {
        let footprint = handle_unregister_footprint_library(
            &json!({ "nickname": "Parts", "scope": "project" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(footprint.is_error, "{footprint:?}");
        let out: serde_json::Value = serde_json::from_str(&result_text(&footprint)).unwrap();
        assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
        assert_eq!(out["error"]["field"], "project", "{out}");

        let symbol = handle_unregister_symbol_library(
            &json!({ "nickname": "Parts", "scope": "project" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(symbol.is_error, "{symbol:?}");
        let out: serde_json::Value = serde_json::from_str(&result_text(&symbol)).unwrap();
        assert_eq!(out["error"]["kind"], "invalid_argument", "{out}");
        assert_eq!(out["error"]["field"], "project", "{out}");
    }

    #[test]
    fn lib_table_target_path_resolves_global_scope_with_an_optional_project() {
        // Global scope is unit-tested against a stand-in table path: the
        // handler resolves the user's real KiCad config, which no test may
        // write. The resolution, not the real path, is what is under test.
        let tmp = tempfile::tempdir().unwrap();
        let fake_global = tmp.path().join("global").join("sym-lib-table");
        let project = tmp.path().join("board.kicad_pro");
        std::fs::write(&project, "{}\n").unwrap();

        let (table, check_dir) = lib_table_target_path(
            "global",
            None,
            Some(fake_global.clone()),
            "sym-lib-table",
            "unregister_symbol_library",
        )
        .unwrap();
        assert_eq!(table, fake_global);
        assert_eq!(check_dir, None, "no project, no reference check");

        let (table, check_dir) = lib_table_target_path(
            "global",
            Some(project.to_str().unwrap()),
            Some(fake_global.clone()),
            "sym-lib-table",
            "unregister_symbol_library",
        )
        .unwrap();
        assert_eq!(table, fake_global);
        assert_eq!(
            check_dir,
            Some(tmp.path().to_path_buf()),
            "global scope with a project preflights that project"
        );

        let (table, check_dir) = lib_table_target_path(
            "project",
            Some(project.to_str().unwrap()),
            Some(fake_global),
            "sym-lib-table",
            "unregister_symbol_library",
        )
        .unwrap();
        assert_eq!(table, tmp.path().join("sym-lib-table"));
        assert_eq!(check_dir, Some(tmp.path().to_path_buf()));
    }

    /// The env lock is held across the await, as in
    /// `search_skips_a_disabled_library`: the global table is read.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn unregister_for_global_scope_reports_unchanged_without_touching_anything() {
        // A nickname the real global table cannot hold, so the removal is a
        // no-op whatever the developer's KiCad config contains, and the
        // global resolution path is exercised end to end without writing it.
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let project = PlacementProject::copy();
        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({
                "nickname": "CopperpourUnreg73Test",
                "scope": "global",
                "project": project.project.to_str().unwrap()
            }),
        )
        .await;
        assert!(!is_err, "{body}");
        assert_eq!(body["state"], "unchanged", "{body}");
        assert!(
            body["table"]
                .as_str()
                .unwrap_or("")
                .contains("sym-lib-table"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn unregister_reports_unchanged_when_only_references_remain() {
        // The entry is already gone but the schematic still names it: the
        // caller must be able to retire the nickname, so the preflight does
        // not run for an absent entry — `unchanged`, not a permanent
        // plan_blocked.
        let project = PlacementProject::copy();
        let table = project.write_sym_table("Device");

        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({ "nickname": "Device", "scope": "project", "project": project.project.to_str().unwrap() }),
        )
        .await;
        assert!(is_err, "first removal must be refused: {body}");

        // Remove the entry out from under the tool, then retry.
        std::fs::write(&table, "(sym_lib_table\n  (version 7)\n)\n").unwrap();
        let (is_err, body) = served_call(
            "unregister_symbol_library",
            json!({ "nickname": "Device", "scope": "project", "project": project.project.to_str().unwrap() }),
        )
        .await;
        assert!(!is_err, "{body}");
        assert_eq!(body["state"], "unchanged", "{body}");
    }
}

/// #1311: `search_symbols` and `search_footprints` read the project's libraries
/// before the global ones, so a `limit` reached in the global libraries does
/// not cut off the project's own.
mod project_library_search_tests {
    use super::*;
    use std::path::Path;

    /// A library table of `kind` (`sym` or `fp`) naming `rows`, as
    /// (nickname, uri, disabled).
    fn lib_table(kind: &str, rows: &[(&str, &Path, bool)]) -> String {
        let mut table = format!("({kind}_lib_table\n\t(version 7)\n");
        for (name, uri, disabled) in rows {
            table.push_str(&format!(
                "\t(lib (name \"{name}\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"){})\n",
                uri.display().to_string().replace('\\', "/"),
                if *disabled { " (disabled)" } else { "" }
            ));
        }
        table.push_str(")\n");
        table
    }

    /// `<dir>/<name>.kicad_sym` holding one symbol, `symbol`.
    fn symbol_library(dir: &Path, name: &str, symbol: &str) -> PathBuf {
        let file = dir.join(format!("{name}.kicad_sym"));
        std::fs::write(
            &file,
            format!(
                "(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"test\")\n\t(symbol \"{symbol}\"\n\t\t(property \"Reference\" \"U\" (at 0 0 0))\n\t\t(property \"Value\" \"{symbol}\" (at 0 0 0))\n\t)\n)\n"
            ),
        )
        .unwrap();
        file
    }

    /// `<dir>/<name>.pretty` holding one footprint, `footprint`.
    fn footprint_library(dir: &Path, name: &str, footprint: &str) -> PathBuf {
        let library = dir.join(format!("{name}.pretty"));
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(
            library.join(format!("{footprint}.kicad_mod")),
            format!("(footprint \"{footprint}\"\n\t(version 20241229)\n\t(generator \"test\")\n\t(layer \"F.Cu\")\n)\n"),
        )
        .unwrap();
        library
    }

    /// Puts `KICAD_CONFIG_HOME` back when the test ends.
    struct ConfigHome(Option<std::ffi::OsString>);
    impl Drop for ConfigHome {
        fn drop(&mut self) {
            match self.0.take() {
                // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
                Some(value) => unsafe { std::env::set_var("KICAD_CONFIG_HOME", value) },
                // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
                None => unsafe { std::env::remove_var("KICAD_CONFIG_HOME") },
            }
        }
    }

    /// The `id` of each result, in order, and `truncated`.
    fn ids(result: &CallToolResult) -> (Vec<String>, bool) {
        let output: serde_json::Value = serde_json::from_str(&result_text(result)).unwrap();
        let ids = output["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["id"].as_str().unwrap().to_string())
            .collect();
        (ids, output["truncated"] == true)
    }

    /// The global table holds `Stock` and `Parts`, the project's `Mine` and
    /// its own `Parts`: the project's two come first, in its table's order,
    /// and a `limit` of 1 keeps the project's match.
    ///
    /// The env lock is held across the awaits on purpose: the awaited search
    /// reads `KICAD_CONFIG_HOME`, and the test's runtime drives no other task
    /// that could wait for the lock.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn search_symbols_reads_the_project_libraries_first() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let (config, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(config.path().join("10.0")).unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        let (global, own) = (config.path(), project.path());
        std::fs::write(
            global.join("10.0").join("sym-lib-table"),
            lib_table(
                "sym",
                &[
                    ("Stock", &symbol_library(global, "Stock", "R_STOCK"), false),
                    (
                        "Parts",
                        &symbol_library(global, "Parts", "R_GLOBAL_PARTS"),
                        false,
                    ),
                ],
            ),
        )
        .unwrap();
        std::fs::write(
            own.join("sym-lib-table"),
            lib_table(
                "sym",
                &[
                    ("Mine", &symbol_library(own, "Mine", "R_MINE"), false),
                    (
                        "Parts",
                        &symbol_library(own, "Parts", "R_PROJECT_PARTS"),
                        false,
                    ),
                ],
            ),
        )
        .unwrap();
        async fn search(project: &Path, limit: u64) -> CallToolResult {
            super::super::search_and_info::handle_search_symbols(
                &json!({"query": "R_", "project_dir": project, "limit": limit}),
                &test_ctx(),
            )
            .await
            .unwrap()
        }

        assert_eq!(
            ids(&search(own, 10).await),
            (
                vec![
                    "Mine:R_MINE".to_string(),
                    "Parts:R_PROJECT_PARTS".to_string(),
                    "Stock:R_STOCK".to_string()
                ],
                false
            )
        );
        assert_eq!(
            ids(&search(own, 1).await),
            (vec!["Mine:R_MINE".to_string()], true)
        );
    }

    /// As for symbols: the project's `fp-lib-table` is read, before the global
    /// one, its `Parts` over the global `Parts`, and a disabled global library
    /// is left out, as `search_symbols` leaves one out. Without `project_dir`,
    /// the configured project is read.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn search_footprints_reads_the_project_libraries_first() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let (config, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(config.path().join("10.0")).unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        let (global, own) = (config.path(), project.path());
        std::fs::write(
            global.join("10.0").join("fp-lib-table"),
            lib_table(
                "fp",
                &[
                    (
                        "Stock",
                        &footprint_library(global, "Stock", "PAD_STOCK"),
                        false,
                    ),
                    ("Off", &footprint_library(global, "Off", "PAD_OFF"), true),
                    (
                        "Parts",
                        &footprint_library(global, "Parts", "PAD_GLOBAL_PARTS"),
                        false,
                    ),
                ],
            ),
        )
        .unwrap();
        std::fs::write(
            own.join("fp-lib-table"),
            lib_table(
                "fp",
                &[
                    ("Mine", &footprint_library(own, "Mine", "PAD_MINE"), false),
                    (
                        "Parts",
                        &footprint_library(own, "Parts", "PAD_PROJECT_PARTS"),
                        false,
                    ),
                ],
            ),
        )
        .unwrap();
        async fn search_in(args: serde_json::Value, ctx: &ToolContext) -> CallToolResult {
            super::super::search_and_info::handle_search_footprints(&args, ctx)
                .await
                .unwrap()
        }
        async fn search(args: serde_json::Value) -> CallToolResult {
            search_in(args, &test_ctx()).await
        }

        assert_eq!(
            ids(&search(json!({"query": "pad_", "project_dir": own})).await),
            (
                vec![
                    "Mine:PAD_MINE".to_string(),
                    "Parts:PAD_PROJECT_PARTS".to_string(),
                    "Stock:PAD_STOCK".to_string()
                ],
                false
            )
        );
        assert_eq!(
            ids(&search(json!({"query": "pad_", "project_dir": own, "limit": 1})).await),
            (vec!["Mine:PAD_MINE".to_string()], true)
        );
        let mut configured = test_ctx();
        configured.config.project_dir = Some(own.to_path_buf());
        assert_eq!(
            ids(&search_in(json!({"query": "pad_", "limit": 1}), &configured).await),
            (vec!["Mine:PAD_MINE".to_string()], true)
        );
        // Without a project, only the global libraries are read.
        assert_eq!(
            ids(&search(json!({"query": "pad_"})).await),
            (
                vec![
                    "Stock:PAD_STOCK".to_string(),
                    "Parts:PAD_GLOBAL_PARTS".to_string()
                ],
                false
            )
        );
    }

    /// A library table that exists but cannot be read (here a directory) is
    /// refused, whether it is the project's or the global one, by both
    /// searches: read as no libraries, it would give an answer of no matches
    /// that looks complete. A project without a table of its own still
    /// searches the global libraries.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn searches_refuse_a_library_table_they_cannot_read() {
        let _env = crate::tools::KICAD_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = ConfigHome(std::env::var_os("KICAD_CONFIG_HOME"));
        let (config, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let tables = config.path().join("10.0");
        std::fs::create_dir_all(&tables).unwrap();
        // SAFETY: serialized by `KICAD_ENV_LOCK` held for the scope of the test (including `ConfigHome::drop`).
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", config.path()) };
        let (global, own) = (config.path(), project.path());
        std::fs::write(
            tables.join("sym-lib-table"),
            lib_table(
                "sym",
                &[("Stock", &symbol_library(global, "Stock", "R_STOCK"), false)],
            ),
        )
        .unwrap();
        std::fs::write(
            tables.join("fp-lib-table"),
            lib_table(
                "fp",
                &[(
                    "Stock",
                    &footprint_library(global, "Stock", "PAD_STOCK"),
                    false,
                )],
            ),
        )
        .unwrap();
        async fn search(tool: &str, query: &str, project: &Path) -> CallToolResult {
            let args = json!({"query": query, "project_dir": project});
            match tool {
                "sym" => super::super::search_and_info::handle_search_symbols(&args, &test_ctx())
                    .await
                    .unwrap(),
                _ => super::super::search_and_info::handle_search_footprints(&args, &test_ctx())
                    .await
                    .unwrap(),
            }
        }
        /// Asserts `result` is the read refusal for `table`.
        fn refused(result: &CallToolResult, table: &str) {
            let text = result_text(result);
            assert!(
                result.is_error,
                "an unreadable {table} must not be searched as empty: {text}"
            );
            let body: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
            let message = body["message"].as_str().unwrap_or("");
            assert!(
                message.contains("Cannot read lib-table") && message.contains(table),
                "the refusal names the table: {body}"
            );
        }

        // No project table: the global libraries are searched.
        assert_eq!(
            ids(&search("sym", "R_", own).await),
            (vec!["Stock:R_STOCK".to_string()], false)
        );
        assert_eq!(
            ids(&search("fp", "pad_", own).await),
            (vec!["Stock:PAD_STOCK".to_string()], false)
        );

        // The project's table cannot be read.
        std::fs::create_dir(own.join("sym-lib-table")).unwrap();
        std::fs::create_dir(own.join("fp-lib-table")).unwrap();
        refused(&search("sym", "R_", own).await, "sym-lib-table");
        refused(&search("fp", "pad_", own).await, "fp-lib-table");

        // The global table cannot be read; the project has no table.
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::remove_file(tables.join("sym-lib-table")).unwrap();
        std::fs::remove_file(tables.join("fp-lib-table")).unwrap();
        std::fs::create_dir(tables.join("sym-lib-table")).unwrap();
        std::fs::create_dir(tables.join("fp-lib-table")).unwrap();
        refused(
            &search("sym", "R_", elsewhere.path()).await,
            "sym-lib-table",
        );
        refused(
            &search("fp", "pad_", elsewhere.path()).await,
            "fp-lib-table",
        );
    }
}

/// `top_level_symbol_names` as it was before #1481, kept to check the new one
/// against.
fn top_level_symbol_names_before_1481(content: &str) -> anyhow::Result<Vec<String>> {
    let root = copperpour_sexp::parser::parse_sexp(content)
        .map_err(|e| anyhow::anyhow!("failed to parse .kicad_sym library: {e}"))?;
    let mut names: Vec<String> = root
        .find_all("symbol")
        .into_iter()
        .filter_map(|sym| sym.get(1).and_then(|n| n.as_str()).map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// Asserts that `top_level_symbol_names` gives what it gave before #1481, the
/// error message included, and returns how many names it gives.
fn assert_symbol_names_as_before(content: &str, what: &str) -> usize {
    let now = top_level_symbol_names(content).map_err(|error| error.to_string());
    let before = top_level_symbol_names_before_1481(content).map_err(|error| error.to_string());
    assert_eq!(now, before, "{what}");
    now.map_or(0, |names| names.len())
}

/// Every `.kicad_sym` file under `directory`, in path order.
fn symbol_libraries_under(directory: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut libraries = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "kicad_sym")
            {
                libraries.push(path);
            }
        }
    }
    libraries.sort();
    libraries
}

#[test]
fn symbol_names_are_what_the_parse_before_1481_gave() {
    let mut names = 0;
    let libraries = symbol_libraries_under(&crate::test_support::core_fixtures_dir());
    assert!(libraries.len() >= 30, "{} libraries", libraries.len());
    for path in &libraries {
        let content = std::fs::read_to_string(path).unwrap();
        names += assert_symbol_names_as_before(&content, &path.display().to_string());
    }
    assert!(names >= libraries.len(), "{names} names");
    // Files the scan leaves to the parser: malformed ones keep their error,
    // and odd but readable ones their names.
    for content in [
        "",
        "(kicad_symbol_lib (symbol \"A\")",
        "(kicad_symbol_lib (symbol \"A))",
        "(kicad_symbol_lib\u{a0}(symbol \"A\"))",
        "(kicad_symbol_lib (symbol \"B\") (symbol \"A\")) (symbol \"C\")",
        "(kicad_symbol_lib (symbol \"B\") (symbol \"A\") (symbol \"B\"))\u{a0}\r\n",
        "kicad_symbol_lib",
    ] {
        assert_symbol_names_as_before(content, &format!("{content:?}"));
    }
}

/// Times `top_level_symbol_names` against its copy from before #1481 on every
/// `.kicad_sym` under the directory named by `COPPERPOUR_SYMBOL_NAMES_BENCH`
/// (KiCad's `share/kicad/symbols`, say), checks that both give the same on
/// each, and prints Markdown table rows: the whole directory, read from disk
/// as `search_symbols` reads it and already in memory, then its largest file
/// in memory.
///
/// ```text
/// COPPERPOUR_SYMBOL_NAMES_BENCH=<directory> cargo test -p copperpour-tools-library --release \
///     --lib symbol_names_timing -- --ignored --nocapture
/// ```
#[test]
#[ignore = "timing: set COPPERPOUR_SYMBOL_NAMES_BENCH to a directory and build with --release"]
fn symbol_names_timing() {
    let Some(directory) = std::env::var("COPPERPOUR_SYMBOL_NAMES_BENCH")
        .ok()
        .filter(|directory| !directory.is_empty())
    else {
        eprintln!("symbol_names_timing: set COPPERPOUR_SYMBOL_NAMES_BENCH to a directory");
        return;
    };
    if cfg!(debug_assertions) {
        eprintln!("symbol_names_timing: this is a debug build; time with --release");
    }
    let libraries: Vec<(std::path::PathBuf, String)> =
        symbol_libraries_under(std::path::Path::new(&directory))
            .into_iter()
            .map(|path| {
                let content = std::fs::read_to_string(&path).unwrap();
                (path, content)
            })
            .collect();
    assert!(!libraries.is_empty(), "no .kicad_sym under {directory}");
    // The fastest of three runs.
    let time = |run: &dyn Fn() -> usize| {
        let mut best = std::time::Duration::MAX;
        let mut names = 0;
        for _ in 0..3 {
            let started = std::time::Instant::now();
            names = run();
            best = best.min(started.elapsed());
        }
        (best, names)
    };
    let mut names = 0;
    for (path, content) in &libraries {
        names += assert_symbol_names_as_before(content, &path.display().to_string());
    }
    let count = |names: anyhow::Result<Vec<String>>| names.map_or(0, |names| names.len());
    let bytes: usize = libraries.iter().map(|(_, content)| content.len()).sum();
    println!("| libraries | bytes | names | before | after |");
    println!("|---|---|---|---|---|");
    let (before, _) = time(&|| {
        libraries
            .iter()
            .map(|(_, content)| count(top_level_symbol_names_before_1481(content)))
            .sum()
    });
    let (after, _) = time(&|| {
        libraries
            .iter()
            .map(|(_, content)| count(top_level_symbol_names(content)))
            .sum()
    });
    println!(
        "| {} in `{directory}` | {bytes} | {names} | {before:.1?} | {after:.1?} |",
        libraries.len()
    );
    let read_and_count = |names_of: &dyn Fn(&str) -> anyhow::Result<Vec<String>>| {
        libraries
            .iter()
            .map(|(path, _)| count(names_of(&std::fs::read_to_string(path).unwrap())))
            .sum()
    };
    let (before, _) = time(&|| read_and_count(&top_level_symbol_names_before_1481));
    let (after, _) = time(&|| read_and_count(&top_level_symbol_names));
    println!("| the same, read from disk | | | {before:.1?} | {after:.1?} |");
    let (path, content) = libraries
        .iter()
        .max_by_key(|(_, content)| content.len())
        .unwrap();
    let (before, largest) = time(&|| count(top_level_symbol_names_before_1481(content)));
    let (after, _) = time(&|| count(top_level_symbol_names(content)));
    println!(
        "| `{}` | {} | {largest} | {before:.1?} | {after:.1?} |",
        path.file_name().unwrap().to_string_lossy(),
        content.len()
    );
}
