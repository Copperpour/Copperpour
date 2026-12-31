//! A `.kicad_dbl` can hold a user name, a password or a whole connection
//! string. None of them reaches an answer, an error, the log or a stored
//! error report (#139): the real server, over stdio, logging everything.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const USER: &str = "zq-user";
const PASSWORD: &str = "zq-password";
/// The libraries whose database is read.
const READ: [&str; 3] = ["reads", "source_reads", "configured_reads"];
/// A database that cannot be opened: SQLite's error names it.
const UNREADABLE: &str = "a zq-password";

/// The name of a data source, unlike any the computer has.
fn dsn(name: &str) -> String {
    format!("copperpour-test-{}-{name}", std::process::id())
}

/// The user's registered ODBC data sources, until dropped.
struct Registered(#[cfg_attr(unix, allow(dead_code))] Vec<String>);

/// Register the user's data sources, each with a login: on Windows in the
/// registry, elsewhere in the file `ini`.
fn register(project: &Path, ini: &Path) -> Registered {
    let login = format!("Uid={USER} Pwd={PASSWORD}");
    let file = |name: &str| project.join(name).display().to_string();
    let mut text = String::new();
    let mut registered = Registered(Vec::new());
    for (name, driver, database) in [
        ("source_reads", "SQLite3", file("parts.sqlite")),
        ("source_other_driver", &login, login.clone()),
        ("source_missing", "SQLite3", file(&login)),
        ("source_relative", "SQLite3", login.clone()),
    ] {
        registered.0.push(dsn(name));
        let settings =
            format!("Driver={driver}\nDatabase={database}\nUID={USER}\nPWD={PASSWORD}\n");
        #[cfg(windows)]
        for (setting, value) in settings.lines().filter_map(|line| line.split_once('=')) {
            let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
            let (key, _) = user
                .create_subkey(format!("{ODBC_INI}{}", dsn(name)))
                .unwrap();
            key.set_value(setting, &value).unwrap();
        }
        text += &format!("[{}]\n{settings}", dsn(name));
    }
    std::fs::write(ini, text).unwrap();
    registered
}

#[cfg(windows)]
const ODBC_INI: &str = r"Software\ODBC\ODBC.INI\";

#[cfg(windows)]
impl Drop for Registered {
    fn drop(&mut self) {
        let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        for name in &self.0 {
            let _ = user.delete_subkey_all(format!("{ODBC_INI}{name}"));
        }
    }
}

/// The `dblib_sources` of the server configuration, each with a login.
fn configured(project: &Path) -> String {
    let login = format!("Uid={USER};Pwd={PASSWORD}");
    let reads = project.join("parts.sqlite").display().to_string();
    let mut text = String::from("auto_load_toolsets = true\n[dblib_sources]\n");
    for (name, source) in [
        (
            "configured_reads",
            format!("Driver=SQLite3;Database={reads};{login}"),
        ),
        (
            "configured_other_driver",
            format!("Driver=PostgreSQL;Server=db;{login}"),
        ),
        ("configured_relative", login.clone()),
        (
            "configured_missing",
            format!("${{CWD}}/gone.sqlite;{login}"),
        ),
    ] {
        text += &format!("{name} = {}\n", json!(source));
    }
    text
}

/// The `source` of each library, all refused but those of `READ`.
fn sources() -> Vec<(&'static str, Value)> {
    let login = format!("Uid={USER};Pwd={PASSWORD}");
    let unseparated = format!("Uid={USER} Pwd={PASSWORD}");
    let entry_of = |name| json!({"type": "odbc", "dsn": dsn(name), "password": PASSWORD});
    let odbc = |text: String| json!({"type": "odbc", "connection_string": text});
    let mut reads = odbc(format!(
        "Driver=SQLite3;Database=${{CWD}}/parts.sqlite;{login}"
    ));
    let mut data_source = json!({"type": "odbc", "dsn": dsn("absent")});
    for source in [&mut reads, &mut data_source] {
        source["username"] = json!(USER);
        source["password"] = json!(PASSWORD);
    }
    vec![
        ("reads", reads),
        ("data_source", data_source),
        (
            "data_source_with_login",
            json!({"type": "odbc", "dsn": format!("parts;{login}")}),
        ),
        (
            "data_source_url",
            json!({"type": "odbc", "dsn": format!("postgres://{USER}:{PASSWORD}@db/parts")}),
        ),
        (
            "other_driver",
            odbc(format!("Driver={{PostgreSQL}};Server=db;{login}")),
        ),
        (
            "other_driver_unseparated",
            odbc(format!("Driver=PostgreSQL {unseparated}")),
        ),
        (
            "other_driver_open_brace",
            odbc(format!("Driver={{PostgreSQL;{login}")),
        ),
        ("no_driver", odbc(login.clone())),
        (
            "sqlite_unseparated",
            odbc(format!("Driver=SQLite3 {unseparated}")),
        ),
        (
            "sqlite_missing",
            odbc(format!(
                "Driver=SQLite3;Database=/gone.sqlite {unseparated}"
            )),
        ),
        (
            "sqlite_relative",
            odbc(format!("Driver=SQLite3;Database=gone.sqlite {unseparated}")),
        ),
        (
            "sqlite_unknown_variable",
            odbc(format!(
                "Driver=SQLite3;Database=${{NOWHERE}}/a {unseparated}"
            )),
        ),
        (
            "sqlite_unreadable",
            odbc(format!("Driver=SQLite3;Database=${{CWD}}/{UNREADABLE}")),
        ),
        (
            "kicad_11_missing",
            json!({"type": "sqlite", "path": format!("/gone.sqlite;{login}")}),
        ),
        ("configured_reads", entry_of("absent")),
        ("configured_other_driver", entry_of("absent")),
        ("configured_relative", entry_of("absent")),
        ("configured_missing", entry_of("absent")),
        ("source_reads", entry_of("source_reads")),
        ("source_other_driver", entry_of("source_other_driver")),
        ("source_missing", entry_of("source_missing")),
        ("source_relative", entry_of("source_relative")),
        ("source_is_text", json!(format!("Driver=SQLite3;{login}"))),
        (
            "text_is_a_list",
            json!({"type": "odbc", "connection_string": [login.clone()]}),
        ),
        ("cut_short", odbc(login.clone())),
        ("no_file", odbc(login)),
    ]
}

fn write_project(project: &Path) {
    let mut table = String::from("(sym_lib_table (version 7)\n");
    table.push_str(
        r#"(lib (name "Base") (type "KiCad") (uri "${KIPRJMOD}/Base.kicad_sym") (options "") (descr "") (hidden))"#,
    );
    for (name, source) in sources() {
        let library = json!({
            "meta": {"version": 1},
            "name": name,
            "source": source,
            "libraries": [{
                "name": "R", "table": "R", "key": "Id", "symbols": "Symbol",
                "footprints": "Footprint", "fields": [],
            }],
        });
        let mut text = library.to_string();
        if name == "cut_short" {
            text.truncate(text.find(PASSWORD).unwrap() + PASSWORD.len());
        }
        if name != "no_file" {
            std::fs::write(project.join(format!("{name}.kicad_dbl")), text).unwrap();
        }
        table.push_str(&format!(
            "\n(lib (name \"{name}\") (type \"Database\") (uri \"${{KIPRJMOD}}/{name}.kicad_dbl\") (options \"\") (descr \"\"))"
        ));
    }
    std::fs::write(project.join("sym-lib-table"), table + ")\n").unwrap();
    std::fs::write(
        project.join("Base.kicad_sym"),
        r#"(kicad_symbol_lib (version 20251024) (generator "t") (symbol "R" (property "Reference" "R" (at 0 0 0)) (property "Value" "R" (at 0 0 0))))"#,
    )
    .unwrap();
    std::fs::write(
        project.join("a.kicad_sch"),
        r#"(kicad_sch (version 20250114) (generator "eeschema") (uuid "5d1c0b1e-0000-4000-8000-000000000139") (paper "A4") (lib_symbols))"#,
    )
    .unwrap();
    let unreadable = project.join(UNREADABLE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&unreadable, "").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    #[cfg(not(unix))]
    std::fs::create_dir(unreadable).unwrap();
    rusqlite::Connection::open(project.join("parts.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE R (Id TEXT, Symbol TEXT, Footprint TEXT);
             INSERT INTO R VALUES ('1', 'Base:R', '');",
        )
        .unwrap();
}

/// The text of every file under `dir`.
fn texts(dir: &Path, found: &mut String) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            texts(&entry.path(), found);
        } else {
            let bytes = std::fs::read(entry.path()).unwrap();
            found.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
}

#[test]
fn a_database_librarys_login_reaches_no_answer_log_or_report() {
    let project = tempfile::tempdir().unwrap();
    // Holds the log and the state folder with any stored report.
    let home = tempfile::tempdir().unwrap();
    write_project(project.path());
    let log = home.path().join("stderr.log");
    // Outside the folders whose files must hold no login. It also holds the
    // server's configuration.
    let odbc = tempfile::tempdir().unwrap();
    let ini = odbc.path().join("odbc.ini");
    let config = odbc.path().join("copperpour.toml");
    std::fs::write(&config, configured(project.path())).unwrap();
    let _registered = register(project.path(), &ini);
    let mut server = Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .arg("--config")
        .arg(config)
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("COPPERPOUR_HOME", home.path())
        .env("APPDATA", home.path())
        .env("KICAD_CONFIG_HOME", home.path().join("kicad"))
        .env("COPPERPOUR_STATE_DIR", home.path().join("state"))
        .env("ODBCINI", ini)
        .env("ODBCSYSINI", odbc.path().join("none"))
        .env_remove("ODBCSEARCH")
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut answers = String::new();
    let mut id = 0;
    let mut request = |method: &str, params: Value| -> Value {
        id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{message}").unwrap();
        loop {
            let mut line = String::new();
            assert!(stdout.read_line(&mut line).unwrap() > 0, "server closed");
            answers.push_str(&line);
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == id {
                return answer["result"].clone();
            }
        }
    };
    request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "t", "version": "0"},
        }),
    );
    let mut call = |tool: &str, mut arguments: Value| {
        // Placement finds the project from its schematic.
        if !["add_schematic_component", "get_installation_info"].contains(&tool) {
            arguments["project_dir"] = json!(project.path());
        }
        request("tools/call", json!({"name": tool, "arguments": arguments}))
    };
    let installation = call("get_installation_info", json!({}));
    assert_ne!(installation["isError"], true, "{installation}");
    call("list_symbol_libraries", json!({}));
    let missing = call("get_symbol_info", json!({"lib_id": "reads:R/2"}));
    assert_eq!(missing["isError"], true, "{missing}");
    let found = call("search_symbols", json!({"query": "1"})).to_string();
    for (name, _) in sources() {
        let lib_id = format!("{name}:R/1");
        let info = call("get_symbol_info", json!({"lib_id": lib_id}));
        let reads = cfg!(feature = "dblib") && READ.contains(&name);
        assert_eq!(info["isError"] == true, !reads, "{name}: {info}");
        let warned = found.contains(&format!("library '{name}'"));
        assert_eq!(warned, !reads, "{name}: {found}");
        let file = project.path().join(format!("{name}.kicad_dbl"));
        call(
            "get_symbol_info",
            json!({"library_path": file, "symbol_name": "R/1"}),
        );
        let target = project.path().join("new.kicad_sym");
        let copied = call(
            "copy_symbol",
            json!({"lib_id": lib_id, "target_library_path": target, "name": "new"}),
        );
        let placed = call(
            "add_schematic_component",
            json!({
                "schematic": project.path().join("a.kicad_sch"),
                "lib_id": lib_id, "value": "1", "x": 100.0, "y": 100.0,
            }),
        );
        assert_eq!(placed["isError"] == true, !reads, "{name}: {placed}");
        assert_eq!(copied["isError"], true, "{name}: {copied}");
        assert!(copied.to_string().contains(name), "{copied}");
        assert!(reads || placed.to_string().contains(name), "{placed}");
    }
    drop(stdin);
    server.wait().unwrap();

    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("get_symbol_info"), "{logged}");
    // The refusals are expected ones: none is kept as an error report.
    let mut reports = String::new();
    texts(&home.path().join("state/pending_reports"), &mut reports);
    assert_eq!(reports, "");
    let mut kept = String::new();
    texts(home.path(), &mut kept);
    kept += &std::fs::read_to_string(project.path().join("a.kicad_sch")).unwrap();
    for secret in [USER, PASSWORD] {
        assert!(!answers.contains(secret), "{answers}");
        assert!(!kept.contains(secret), "{kept}");
    }
}
