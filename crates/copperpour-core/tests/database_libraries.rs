//! Reading and placing the symbols of a KiCad database library (`.kicad_dbl`)
//! over SQLite (#139), served.

use copperpour_core::{mcp::handler::McpHandler, tools::ServerConfig};
use serde_json::{Value, json};
use std::path::Path;

/// Holds the `odbc.ini` files of `a_data_source_names_the_database`: the user's,
/// `user.ini`, and the system's.
const ODBC_FOLDER: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/odbc");

/// The fixture project, with the database `parts.sql` makes.
fn project() -> tempfile::TempDir {
    // No test of this binary reads the user's KiCad settings once a folder
    // that is not there takes their place.
    static NO_SETTINGS: std::sync::Once = std::sync::Once::new();
    NO_SETTINGS.call_once(|| {
        let nowhere = tempfile::tempdir().unwrap().path().join("kicad");
        // SAFETY: every test calls this first and waits here until it is done.
        unsafe {
            std::env::set_var("ODBCINI", format!("{ODBC_FOLDER}/user.ini"));
            std::env::set_var("ODBCSYSINI", ODBC_FOLDER);
            std::env::remove_var("ODBCSEARCH");
            std::env::set_var("KICAD_CONFIG_HOME", nowhere);
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/database_library_kicad11");
    for file in [
        "Base.kicad_sym",
        "parts.kicad_dbl",
        "placed.kicad_sch",
        "sym-lib-table",
    ] {
        std::fs::copy(fixture.join(file), dir.path().join(file)).unwrap();
    }
    #[cfg(feature = "dblib")]
    rusqlite::Connection::open(dir.path().join("parts.sqlite"))
        .unwrap()
        .execute_batch(&std::fs::read_to_string(fixture.join("parts.sql")).unwrap())
        .unwrap();
    dir
}

async fn call(tool: &str, project: &Path, arguments: Value) -> (bool, Value) {
    call_with(&[], tool, project, arguments).await
}

/// As `call`, with these `dblib_sources`.
async fn call_with(
    sources: &[(&str, &str)],
    tool: &str,
    project: &Path,
    mut arguments: Value,
) -> (bool, Value) {
    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let owned = |(name, source): &(&str, &str)| (name.to_string(), source.to_string());
    handler.set_dblib_sources(sources.iter().map(owned).collect());
    if arguments.get("library_path").is_none() && arguments.get("schematic").is_none() {
        arguments["project_dir"] = json!(project);
    }
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == true,
        serde_json::from_str(text).unwrap(),
    )
}

/// An empty sheet of the project, beside the fixture's own.
fn sheet(project: &Path) -> std::path::PathBuf {
    let path = project.join("new.kicad_sch");
    let sheet = r#"(kicad_sch
	(version 20250610)
	(generator "eeschema")
	(generator_version "9.99")
	(uuid "9a3f7c52-1f0e-4a55-8b61-3d2f5a7c0139")
	(paper "A4")
	(lib_symbols)
	(sheet_instances (path "/" (page "1")))
)
"#;
    std::fs::write(&path, sheet).unwrap();
    path
}

/// A build without the `dblib` feature says so, and a search still answers.
#[cfg(not(feature = "dblib"))]
#[tokio::test]
async fn a_build_without_dblib_says_so() {
    let dir = project();
    let (is_error, body) = call(
        "get_symbol_info",
        dir.path(),
        json!({"lib_id": "Parts:TestPoints/TP-001"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let (is_error, found) = call("search_symbols", dir.path(), json!({"query": "TP-001"})).await;
    assert!(!is_error, "{found}");
    let sheet = sheet(dir.path());
    let before = std::fs::read(&sheet).unwrap();
    let place =
        json!({"schematic": sheet, "lib_id": "Parts:TestPoints/TP-001", "x": 50.8, "y": 50.8});
    let (is_error, refused) = call("add_schematic_component", dir.path(), place).await;
    assert!(is_error, "{refused}");
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    assert_eq!(std::fs::read(&sheet).unwrap(), before);
    for reason in [&body["message"], &found["warnings"][0], &refused["message"]] {
        assert!(
            reason.as_str().unwrap().contains("'dblib' feature"),
            "{reason}"
        );
    }
}

#[cfg(feature = "dblib")]
mod sqlite {
    use super::*;
    use copperpour_schematic_editor::{Property, Schematic};
    use copperpour_sexp::writer::find_balanced_block;

    async fn info(project: &Path, name: &str) -> (bool, Value) {
        let lib_id = format!("Parts:{name}");
        call("get_symbol_info", project, json!({"lib_id": lib_id})).await
    }

    async fn search(project: &Path, query: &str) -> Value {
        let (is_error, body) = call("search_symbols", project, json!({"query": query})).await;
        assert!(!is_error, "{body}");
        body
    }

    fn ids(found: &Value) -> Vec<&str> {
        let results = found["results"].as_array().unwrap();
        results
            .iter()
            .map(|hit| hit["id"].as_str().unwrap())
            .collect()
    }

    /// Edit the project's `.kicad_dbl`.
    fn edit(project: &Path, change: impl FnOnce(&mut Value)) {
        let path = project.join("parts.kicad_dbl");
        let mut settings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut settings);
        std::fs::write(&path, settings.to_string()).unwrap();
    }

    /// Each row reads as the symbol embedded in `placed.kicad_sch`, which
    /// KiCad's ERC finds equal to the one it builds from the row itself.
    #[tokio::test]
    async fn a_row_reads_as_the_symbol_kicad_builds() {
        let dir = project();
        let placed = std::fs::read_to_string(dir.path().join("placed.kicad_sch")).unwrap();
        let start = placed.find("(lib_symbols").unwrap();
        let (start, end) = find_balanced_block(&placed, start).unwrap();
        let embedded = dir.path().join("embedded.kicad_sym");
        let library = placed[start..end]
            .replacen("(lib_symbols", "(kicad_symbol_lib (version 20261130)", 1)
            .replace("(symbol \"Parts:", "(symbol \"");
        std::fs::write(&embedded, library).unwrap();

        for name in [
            "TestPoints/TP-001",
            "TestPoints/TP_002",
            "VoltageRegulators/33",
            "OpAmps/TSV991",
        ] {
            let (is_error, mut read) = info(dir.path(), name).await;
            assert!(!is_error, "{read}");
            let (is_error, mut expected) = call(
                "get_symbol_info",
                dir.path(),
                json!({"library_path": embedded, "symbol_name": name}),
            )
            .await;
            assert!(!is_error, "{expected}");
            assert_eq!(read["lib_id"], format!("Parts:{name}"));
            for body in [&mut read, &mut expected] {
                for key in ["lib_id", "library", "library_path", "revision"] {
                    body.as_object_mut().unwrap().remove(key);
                }
            }
            assert_eq!(read, expected, "{name}");
        }
    }

    /// Keys and mapped columns are searched, and the hidden library the rows
    /// take their symbols from is left out.
    #[tokio::test]
    async fn search_finds_rows_and_leaves_hidden_libraries_out() {
        let dir = project();
        for (query, expected) in [
            ("TP-0", vec!["Parts:TestPoints/TP-001"]),
            ("voltageregulators/3", vec!["Parts:VoltageRegulators/33"]),
            (
                "testpoints",
                vec!["Parts:TestPoints/TP-001", "Parts:TestPoints/TP_002"],
            ),
            // As KiCad shows the key `TP:002`, and as the table has it.
            ("testpoints/tp_002", vec!["Parts:TestPoints/TP_002"]),
            ("tp:002", vec!["Parts:TestPoints/TP_002"]),
            ("ks-5015", vec!["Parts:TestPoints/TP-001"]),
            ("dt33", vec!["Parts:VoltageRegulators/33"]),
        ] {
            let found = search(dir.path(), query).await;
            assert_eq!(ids(&found), expected, "{found}");
            assert!(found.get("warnings").is_none(), "{found}");
        }
        let table = dir.path().join("sym-lib-table");
        let shown = std::fs::read_to_string(&table)
            .unwrap()
            .replace(" (hidden)", "");
        std::fs::write(&table, shown).unwrap();
        let found = search(dir.path(), "dt33").await;
        assert_eq!(
            ids(&found),
            ["Base:LD1086DT33TR", "Parts:VoltageRegulators/33"]
        );
    }

    /// The other ways a `.kicad_dbl` names its database, symbols and
    /// properties.
    #[tokio::test]
    async fn other_forms_of_the_file_are_read() {
        let dir = project();
        // KiCad 11's own SQLite source.
        edit(dir.path(), |settings| {
            settings["source"] = json!({"type": "sqlite", "path": "${CWD}/parts.sqlite"});
            settings["globally_unique_keys"] = json!(true);
            // The first file format, with a property among the fields.
            settings["meta"]["version"] = json!(0);
            let test_points = &mut settings["libraries"][0];
            test_points["properties"] = json!({});
            test_points["fields"] = json!([
                {"column": "MPN", "name": "ki_description"},
                {"column": "Rating", "name": "Rating"},
            ]);
        });
        let set_rating = |project: &Path| {
            rusqlite::Connection::open(project.join("parts.sqlite"))
                .unwrap()
                .execute(
                    "UPDATE TestPoints SET Rating = 10000000000000001, NoBom = 10000000000000001",
                    [],
                )
                .unwrap();
        };
        set_rating(dir.path());
        let (is_error, read) = info(dir.path(), "TP-001").await;
        assert!(!is_error, "{read}");
        assert_eq!(read["properties"]["Description"], "KS-5015", "{read}");
        assert!(read["properties"].get("ki_description").is_none(), "{read}");
        assert_eq!(read["properties"]["Rating"], "10000000000000001", "{read}");
        // KiCad 10, which an unknown KiCad is taken as, reads no such library:
        // its 1.23457E+06 is never this number's text.
        rusqlite::Connection::open(dir.path().join("parts.sqlite"))
            .unwrap()
            .execute("UPDATE TestPoints SET Rating = 1234567", [])
            .unwrap();
        let (_, read) = info(dir.path(), "TP-001").await;
        assert_eq!(read["properties"]["Rating"], "1234567", "{read}");
        assert_eq!(ids(&search(dir.path(), "dt33").await), ["Parts:33"]);

        // A table without a name or a footprints column.
        let dir = project();
        edit(dir.path(), |settings| {
            settings["libraries"][0]["name"] = json!("");
            settings["libraries"][0]["footprints"] = json!("");
            let count = json!({"column": "NoBom", "name": "Count"});
            settings["libraries"][0]["fields"]
                .as_array_mut()
                .unwrap()
                .push(count);
        });
        set_rating(dir.path());
        let (is_error, read) = info(dir.path(), "TP_002").await;
        assert!(!is_error, "{read}");
        // Its field mapped to the footprint still sets it.
        let footprint = "TestPoint:TestPoint_Pad_D1.0mm";
        assert_eq!(read["properties"]["Footprint"], footprint, "{read}");
        // Through ODBC, a number of a NUMERIC column loses its last digits, one
        // of an INTEGER column does not; KiCad 10 writes the E as a capital.
        assert_eq!(read["properties"]["Count"], "10000000000000001", "{read}");
        let rating = read["properties"]["Rating"].as_str().unwrap();
        assert_eq!(rating.to_lowercase(), "1e+16", "{read}");
    }

    /// A library that cannot be used is refused with the reason, which a
    /// search gives as a warning beside the other libraries' matches.
    #[tokio::test]
    async fn an_unusable_library_says_why() {
        type Break = fn(&Path);
        let cases: [(&str, &str, Break); 9] = [
            ("file_not_found", "cannot be read", |project| {
                std::fs::remove_file(project.join("parts.kicad_dbl")).unwrap();
            }),
            ("malformed_file", "not a valid .kicad_dbl", |project| {
                std::fs::write(project.join("parts.kicad_dbl"), "{").unwrap();
            }),
            (
                "plan_blocked",
                "'copperpour test' was not found",
                |project| {
                    edit(project, |settings| {
                        settings["source"] = json!({"type": "odbc", "dsn": "copperpour test"});
                    });
                },
            ),
            ("plan_blocked", "not valid Unicode text", |project| {
                edit(project, |settings| {
                    settings["source"] = json!({"type": "odbc", "dsn": "\u{fffd}"});
                });
            }),
            ("plan_blocked", "it names no database", |project| {
                edit(project, |settings| {
                    settings["source"] = json!({"type": "odbc"})
                });
            }),
            ("plan_blocked", "not a SQLite one", |project| {
                edit(project, |settings| {
                    settings["source"]["connection_string"] =
                        json!("Driver=PostgreSQL;Database=parts");
                });
            }),
            ("plan_blocked", "is relative", |project| {
                edit(project, |settings| {
                    settings["source"]["connection_string"] =
                        json!("Driver=SQLite3;Database=parts.sqlite");
                });
            }),
            ("file_not_found", "database file is missing", |project| {
                std::fs::remove_file(project.join("parts.sqlite")).unwrap();
            }),
            ("plan_blocked", "no such table", |project| {
                edit(project, |settings| {
                    settings["libraries"][0]["table"] = json!("Capacitors");
                });
            }),
        ];
        for (kind, reason, break_it) in cases {
            let dir = project();
            break_it(dir.path());
            let (is_error, body) = info(dir.path(), "TestPoints/TP-001").await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], kind, "{body}");
            if kind == "file_not_found" {
                // The database's own path can hold a password.
                let path = body["error"]["path"].as_str().unwrap();
                assert!(path.ends_with("parts.kicad_dbl"), "{body}");
            }
            let found = search(dir.path(), "TP-001").await;
            for message in [&body["message"], &found["warnings"][0]] {
                let message = message.as_str().unwrap_or_default();
                assert!(message.contains(reason), "{reason}: {body} {found}");
            }
        }
    }

    /// The setting `dblib_sources` names the file for the library of a nickname,
    /// whatever its `.kicad_dbl` names.
    #[tokio::test]
    async fn dblib_sources_names_the_database_instead() {
        let dir = project();
        let known = json!({"lib_id": "Parts:TestPoints/TP-001"});
        let get = |source, name| {
            let (project, known) = (dir.path(), known.clone());
            async move { call_with(&[(name, source)], "get_symbol_info", project, known).await }
        };
        // Another database than the one the library names, which is there too.
        let other = dir.path().join("other.sqlite");
        std::fs::copy(dir.path().join("parts.sqlite"), &other).unwrap();
        rusqlite::Connection::open(&other)
            .unwrap()
            .execute("UPDATE TestPoints SET MPN = 'OTHER'", [])
            .unwrap();
        let other = other.to_str().unwrap();
        let connection = format!("Driver=SQLite3;Database={other};Pwd=secret");
        for source in [other, "${CWD}/other.sqlite", &connection] {
            let (is_error, body) = get(source, "Parts").await;
            assert!(!is_error, "{body}");
            assert_eq!(body["properties"]["MPN"], "OTHER", "{body}");
        }
        let (_, body) = get(other, "parts").await;
        assert_eq!(body["properties"]["MPN"], "KS-5015", "{body}");

        // A library whose own source names nothing: every tool reads the file.
        edit(dir.path(), |settings| {
            settings["source"] = json!({"type": "odbc", "dsn": "copperpour test"});
        });
        let (_, refused) = info(dir.path(), "TestPoints/TP-001").await;
        let refused = refused["message"].as_str().unwrap();
        assert!(refused.contains("'Parts' under dblib_sources"), "{refused}");
        let sheet = sheet(dir.path());
        let id = "Parts:TestPoints/TP-001";
        for (tool, arguments) in [
            ("search_symbols", json!({"query": "OTHER"})),
            (
                "add_schematic_component",
                json!({"schematic": sheet, "lib_id": id, "reference": "TP1", "x": 50.8, "y": 50.8}),
            ),
            // Another symbol: one the sheet holds is placed without the database.
            (
                "batch_place_components",
                json!({"schematic": sheet, "components": [
                    {"lib_id": "Parts:VoltageRegulators/33", "reference": "TP2", "x": 76.2, "y": 50.8},
                ]}),
            ),
            (
                "replace_component",
                json!({"schematic": sheet, "reference": "TP2", "new_lib_id": "Parts:TestPoints/TP_002"}),
            ),
            ("update_symbols_from_library", json!({"schematic": sheet})),
        ] {
            let sources = [("Parts", other)];
            let (is_error, body) = call_with(&sources, tool, dir.path(), arguments).await;
            assert!(!is_error, "{tool}: {body}");
            for problem in ["errors", "failures", "warnings"] {
                let none = body[problem].as_array().is_none_or(Vec::is_empty);
                assert!(none, "{tool}: {body}");
            }
            if tool == "search_symbols" {
                assert!(ids(&body).contains(&id), "{body}");
            }
        }
        assert!(holds(&sheet, "\"OTHER\"") && holds(&sheet, "TestPoints/TP_002"));

        for (source, kind, reason) in [
            (
                "a=b.sqlite",
                "plan_blocked",
                "its database path is relative",
            ),
            ("Driver=SQLite3", "plan_blocked", "names no Database file"),
            (
                "Database=/other.sqlite",
                "plan_blocked",
                "names no SQLite Driver",
            ),
            ("${CWD}/gone.sqlite", "file_not_found", "is missing"),
            (
                "Driver=PostgreSQL;Database=parts",
                "plan_blocked",
                "not a SQLite one",
            ),
        ] {
            let (is_error, body) = get(source, "Parts").await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], kind, "{body}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(reason), "{message}");
            // It names the setting as the place of the fault, not as a way out.
            assert_eq!(message.matches("dblib_sources").count(), 1, "{message}");
            assert!(!message.contains("the user can"), "{message}");
        }
    }

    fn holds(file: &Path, text: &str) -> bool {
        let bytes = std::fs::read(file).unwrap();
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    }

    /// Every file of the project, with its bytes and modified time.
    fn files(project: &Path) -> Vec<(std::ffi::OsString, Vec<u8>, std::time::SystemTime)> {
        let mut files: Vec<_> = std::fs::read_dir(project)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let modified = entry.metadata().unwrap().modified().unwrap();
                // Windows refuses to read an open -shm file.
                let bytes = std::fs::read(entry.path()).unwrap_or_default();
                (entry.file_name(), bytes, modified)
            })
            .collect();
        files.sort();
        files
    }

    /// A library that names a data source reads the file of the user's entry,
    /// else the system's, and a refusal says whose entry to mend.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_data_source_names_the_database() {
        let dir = project();
        edit(dir.path(), |settings| {
            settings["source"] = json!({"type": "odbc", "dsn": "Parts"});
        });
        let write = |file: &str, driver: &str, database: &str| {
            let text = format!("[Parts]\nDriver={driver}\nDatabase={database}\nPWD=secret\n");
            std::fs::create_dir_all(ODBC_FOLDER).unwrap();
            std::fs::write(Path::new(ODBC_FOLDER).join(file), text).unwrap();
        };
        let good = dir.path().join("parts.sqlite");
        let good = good.to_str().unwrap();
        let driver = "/usr/lib/odbc/libsqlite3odbc.so";
        write("user.ini", driver, good);
        write("odbc.ini", driver, "/gone.sqlite");
        let (is_error, body) = info(dir.path(), "TestPoints/TP-001").await;
        assert!(!is_error, "{body}");
        let place = json!({
            "schematic": sheet(dir.path()), "lib_id": "Parts:TestPoints/TP-001",
            "reference": "TP1", "x": 50.8, "y": 50.8,
        });
        let (is_error, body) = call("add_schematic_component", dir.path(), place).await;
        assert!(!is_error, "{body}");

        for (kind, reason, (driver, database)) in [
            ("file_not_found", "is missing", (driver, "/gone.sqlite")),
            ("plan_blocked", "cannot be opened", (driver, "/")),
            ("plan_blocked", "not a SQLite one", ("PostgreSQL", good)),
            ("plan_blocked", "names no Driver", ("", good)),
            ("plan_blocked", "names no Database", (driver, "")),
            ("plan_blocked", "the whole path", (driver, "parts.sqlite")),
            // As a byte that is not UTF-8 is read.
            ("plan_blocked", "not valid Unicode", (driver, "/\u{fffd}")),
        ] {
            write("user.ini", driver, database);
            for owner in ["user", "system"] {
                write("odbc.ini", "SQLite3", good);
                if owner == "system" {
                    write("odbc.ini", driver, database);
                    std::fs::remove_file(Path::new(ODBC_FOLDER).join("user.ini")).unwrap();
                }
                let (is_error, body) = info(dir.path(), "TestPoints/TP-001").await;
                assert!(is_error, "{reason}: {body}");
                assert_eq!(body["error"]["kind"], kind, "{body}");
                let found = search(dir.path(), "TP-001").await;
                for message in [&body["message"], &found["warnings"][0]] {
                    let message = message.as_str().unwrap();
                    assert!(message.contains(reason), "{reason}: {message}");
                    let whose = format!("the {owner} ODBC data source 'Parts'");
                    assert!(message.contains(&whose), "{message}");
                    assert!(!message.contains("sqlite"), "{message}");
                }
            }
        }
    }

    /// Reading changes no file and creates none, also beside a database in
    /// write-ahead-log mode, where SQLite itself adds `-wal` and `-shm`. A row
    /// that is only in the log is read, or the library refused.
    #[tokio::test]
    async fn reading_leaves_the_database_and_its_folder_alone() {
        const ADD: &str =
            "INSERT INTO TestPoints (PartID, Symbol) VALUES ('TP-900', 'Base:TestPoint')";
        async fn read(project: &Path, name: &str) -> (bool, Value) {
            let before = files(project);
            let answer = info(project, name).await;
            search(project, "TP-9").await;
            assert!(files(project) == before, "a file changed: {}", answer.1);
            answer
        }

        let dir = project();
        let (is_error, body) = read(dir.path(), "TestPoints/TP-001").await;
        assert!(!is_error, "{body}");

        // Closed by its writer: the log is merged and gone.
        let database = dir.path().join("parts.sqlite");
        let writer = rusqlite::Connection::open(&database).unwrap();
        writer
            .execute_batch(&format!("PRAGMA journal_mode = WAL; {ADD}"))
            .unwrap();
        drop(writer);
        assert!(!dir.path().join("parts.sqlite-wal").exists());
        let (is_error, body) = read(dir.path(), "TestPoints/TP-900").await;
        assert!(!is_error, "{body}");
        // A program may leave the log there, emptied.
        let log = dir.path().join("parts.sqlite-wal");
        std::fs::write(&log, "").unwrap();
        let (is_error, body) = read(dir.path(), "TestPoints/TP-900").await;
        assert!(!is_error, "{body}");
        std::fs::remove_file(&log).unwrap();

        // A copy of an open database without its -shm file cannot be read
        // without creating one.
        let writer = rusqlite::Connection::open(&database).unwrap();
        writer
            .execute_batch(&ADD.replace("TP-900", "TP-901"))
            .unwrap();
        let copy = project();
        for file in ["parts.sqlite", "parts.sqlite-wal"] {
            std::fs::copy(dir.path().join(file), copy.path().join(file)).unwrap();
        }
        let (is_error, body) = read(copy.path(), "TestPoints/TP-901").await;
        assert!(is_error, "{body}");
        assert!(body["message"].as_str().unwrap().contains("-wal file"));

        // The row is only in the log, so the database file alone lacks it.
        assert!(!holds(&database, "TP-901"));
        assert!(holds(&dir.path().join("parts.sqlite-wal"), "TP-901"));
        // SQLite keeps the log beside the file a link names, and a program
        // that crashed leaves both files.
        #[cfg(unix)]
        {
            let linked = project();
            std::fs::remove_file(linked.path().join("parts.sqlite")).unwrap();
            std::os::unix::fs::symlink(&database, linked.path().join("parts.sqlite")).unwrap();
            let crashed = project();
            for file in ["parts.sqlite", "parts.sqlite-wal", "parts.sqlite-shm"] {
                std::fs::copy(dir.path().join(file), crashed.path().join(file)).unwrap();
            }
            for project in [linked, crashed] {
                let (is_error, body) = info(project.path(), "TestPoints/TP-901").await;
                assert!(!is_error, "{body}");
            }
        }

        // Open in another program: what it has written is read. SQLite notes
        // its readers in the -shm file that program made.
        let but_shm = |project: &Path| {
            let mut files = files(project);
            for file in &mut files {
                if file.0 == "parts.sqlite-shm" {
                    file.1.clear();
                    file.2 = std::time::UNIX_EPOCH;
                }
            }
            files
        };
        let before = but_shm(dir.path());
        let (is_error, body) = info(dir.path(), "TestPoints/TP-901").await;
        assert!(!is_error, "{body}");
        let found = search(dir.path(), "TP-901").await;
        assert_eq!(ids(&found), ["Parts:TestPoints/TP-901"]);
        assert!(but_shm(dir.path()) == before);
        drop(writer);

        // A missing database is not created.
        std::fs::remove_file(&database).unwrap();
        let (is_error, body) = read(dir.path(), "TestPoints/TP-001").await;
        assert!(is_error, "{body}");
    }

    /// What a single row lacks refuses that symbol alone.
    #[tokio::test]
    async fn an_unusable_row_says_why() {
        let dir = project();
        let (is_error, body) = info(dir.path(), "TestPoints/TP-404").await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert!(body["message"].as_str().unwrap().contains("no row has"));

        let database = rusqlite::Connection::open(dir.path().join("parts.sqlite")).unwrap();
        database
            .execute("UPDATE TestPoints SET Symbol = 'Base:Gone'", [])
            .unwrap();
        let (is_error, body) = info(dir.path(), "TestPoints/TP-001").await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body["message"].as_str().unwrap().contains("'Base:Gone'"));

        edit(dir.path(), |settings| {
            settings["libraries"][0]["fields"][0]["column"] = json!("Ohms");
        });
        let (is_error, body) = info(dir.path(), "TestPoints/TP-001").await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body["message"].as_str().unwrap().contains("column 'Ohms'"));
    }

    /// A field's name, its text, and whether it and its name are hidden.
    type Shown = (String, String, bool, bool);

    fn fields<'a>(fields: impl Iterator<Item = &'a Property>) -> Vec<Shown> {
        let mut fields: Vec<_> = fields
            .map(|field| {
                let (name, value) = (field.name.clone(), field.value.clone());
                (name, value, field.is_hidden(), !field.shows_name())
            })
            .collect();
        fields.sort();
        fields
    }

    /// The fields of each symbol the sheet embeds, by name.
    fn embedded(sheet: &Schematic) -> Vec<(String, Vec<Shown>)> {
        let symbols = sheet
            .raw_other
            .iter()
            .find(|node| node.tag() == Some("lib_symbols"));
        let mut symbols: Vec<_> = symbols
            .unwrap()
            .find_all("symbol")
            .into_iter()
            .map(|symbol| {
                let own: Vec<_> = symbol
                    .children()
                    .iter()
                    .filter_map(Property::from_sexp)
                    .collect();
                (symbol.value().unwrap().to_owned(), fields(own.iter()))
            })
            .collect();
        symbols.sort();
        symbols
    }

    /// Placed on an empty sheet, every row gives the symbols of
    /// `placed.kicad_sch`, on which KiCad's ERC and netlist agree with it: also
    /// both units of an amplifier, which share one embedded symbol.
    #[tokio::test]
    async fn rows_are_placed_as_kicad_accepts_them() {
        let dir = project();
        let path = sheet(dir.path());
        let place = json!({
            "schematic": path, "lib_id": "Parts:TestPoints/TP-001", "reference": "TP1",
            "x": 50.8, "y": 50.8
        });
        let (is_error, body) = call("add_schematic_component", dir.path(), place).await;
        assert!(!is_error, "{body}");
        let components = json!([
            {"lib_id": "Parts:TestPoints/TP_002", "reference": "TP2", "x": 101.6, "y": 50.8},
            {"lib_id": "Parts:VoltageRegulators/33", "reference": "U1", "x": 152.4, "y": 50.8},
            {"lib_id": "Parts:OpAmps/TSV991", "reference": "U2", "x": 50.8, "y": 101.6},
            {"lib_id": "Parts:OpAmps/TSV991", "reference": "U2", "unit": 2, "x": 101.6, "y": 101.6},
        ]);
        let batch = json!({"schematic": path, "components": components});
        let (is_error, body) = call("batch_place_components", dir.path(), batch).await;
        assert!(!is_error, "{body}");
        assert_eq!(body["placed_count"], 4, "{body}");

        let placed = Schematic::load(&path).unwrap();
        let expected = Schematic::load(dir.path().join("placed.kicad_sch")).unwrap();
        assert_eq!(embedded(&placed), embedded(&expected));
        assert_eq!(embedded(&placed).len(), 4);
        for expected in &expected.symbols {
            let same = |symbol: &&copperpour_schematic_editor::Symbol| {
                symbol.reference() == expected.reference() && symbol.unit == expected.unit
            };
            let placed = placed.symbols.iter().find(same).unwrap();
            assert_eq!(placed.lib_id, expected.lib_id);
            let excluded = |symbol: &copperpour_schematic_editor::Symbol| {
                let sim = symbol.exclude_from_sim.unwrap_or(false);
                (sim, symbol.in_bom, symbol.on_board)
            };
            assert_eq!(excluded(placed), excluded(expected), "{}", placed.lib_id);
            assert_eq!(
                fields(placed.properties.iter()),
                fields(expected.properties.iter())
            );
        }
        let amplifier = placed
            .symbols
            .iter()
            .filter(|s| s.reference() == Some("U2"));
        assert_eq!(amplifier.map(|s| s.unit).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(placed.symbols.len(), expected.symbols.len());
        // A unit the symbol lacks, and a key spelled as the table has it, which
        // is no name KiCad reads from a sheet.
        for (id, unit, kind, reason) in [
            ("Parts:OpAmps/TSV991", 3, "invalid_argument", "unit"),
            (
                "Parts:TestPoints/TP:002",
                1,
                "plan_blocked",
                "Use 'Parts:TestPoints/TP_002'",
            ),
        ] {
            let place =
                json!({"schematic": path, "lib_id": id, "unit": unit, "x": 152.4, "y": 101.6});
            let (is_error, body) = call("add_schematic_component", dir.path(), place).await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], kind, "{body}");
            assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
        }
    }

    /// A placed library symbol is exchanged for a row, and follows the row when
    /// it changes, except for its own fields. An unreadable database leaves it
    /// as it was.
    #[tokio::test]
    async fn a_row_replaces_a_symbol_and_refreshes_it() {
        const ID: &str = "Parts:TestPoints/TP-001";
        let dir = project();
        let path = sheet(dir.path());
        let place = json!({
            "schematic": path, "lib_id": "Base:TestPoint", "reference": "TP1", "x": 50.8, "y": 50.8
        });
        let (is_error, body) = call("add_schematic_component", dir.path(), place).await;
        assert!(!is_error, "{body}");
        let replace = json!({
            "schematic": path, "reference": "TP1", "new_lib_id": ID, "update_fields": ["Value"]
        });
        let (is_error, body) = call("replace_component", dir.path(), replace).await;
        assert!(!is_error, "{body}");
        assert_eq!(body["new_lib_id"], ID, "{body}");
        assert_eq!(
            body["updated_fields"]["Value"]["current"], "KS5015",
            "{body}"
        );

        let update = json!({"schematic": path});
        let refresh = || call("update_symbols_from_library", dir.path(), update.clone());
        assert_eq!(refresh().await.1["unchanged"], json!([ID]));
        rusqlite::Connection::open(dir.path().join("parts.sqlite"))
            .unwrap()
            .execute("UPDATE TestPoints SET MPN = 'KS-5016', Val = 'KS5016'", [])
            .unwrap();
        assert_eq!(refresh().await.1["updated"], json!([ID]));
        assert!(holds(&path, "KS-5016"));
        let placed = Schematic::load(&path).unwrap();
        let mut own = placed.symbols.iter().next().unwrap().properties.iter();
        assert_eq!(own.find(|p| p.name == "Value").unwrap().value, "KS5015");

        std::fs::remove_file(dir.path().join("parts.sqlite")).unwrap();
        let before = std::fs::read(&path).unwrap();
        let (_, body) = refresh().await;
        let error = body["errors"][0].as_str().unwrap();
        assert!(error.contains("database file is missing"), "{body}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // On a sheet that embeds neither symbol, the other one is still added.
        let place = json!({
            "schematic": path, "lib_id": "Base:TestPoint", "reference": "TP2", "x": 101.6, "y": 50.8
        });
        let (is_error, body) = call("add_schematic_component", dir.path(), place).await;
        assert!(!is_error, "{body}");
        let mut text = std::fs::read_to_string(&path).unwrap();
        let start = text.find("(lib_symbols").unwrap();
        let (start, end) = find_balanced_block(&text, start).unwrap();
        text.replace_range(start..end, "(lib_symbols)");
        std::fs::write(&path, text).unwrap();
        let (_, body) = refresh().await;
        assert_eq!(body["added"], json!(["Base:TestPoint"]), "{body}");
        let error = body["errors"][0].as_str().unwrap();
        assert!(error.contains("database file is missing"), "{body}");
    }

    /// Every placing tool gives the reason a row or its library cannot be used,
    /// and writes nothing but a batch's other parts.
    #[tokio::test]
    async fn an_unusable_row_is_not_placed() {
        type Break = fn(&Path);
        let cases: [(&str, &str, Break); 5] = [
            ("file_not_found", "database file is missing", |project| {
                std::fs::remove_file(project.join("parts.sqlite")).unwrap();
            }),
            ("malformed_file", "not a valid .kicad_dbl", |project| {
                std::fs::write(project.join("parts.kicad_dbl"), "{").unwrap();
            }),
            ("plan_blocked", "no row has that key", |project| {
                let database = rusqlite::Connection::open(project.join("parts.sqlite")).unwrap();
                database.execute("DELETE FROM TestPoints", []).unwrap();
            }),
            // KiCad would look the row up again and again.
            ("plan_blocked", "do not resolve", |project| {
                let database = rusqlite::Connection::open(project.join("parts.sqlite")).unwrap();
                let own = "UPDATE TestPoints SET Symbol = 'Parts:TestPoints/TP-001'";
                database.execute(own, []).unwrap();
            }),
            ("plan_blocked", "is disabled", |project| {
                let table = project.join("sym-lib-table");
                let rows = std::fs::read_to_string(&table).unwrap();
                let at = rows.rfind("(descr \"\")").unwrap();
                std::fs::write(&table, format!("{}(disabled) {}", &rows[..at], &rows[at..]))
                    .unwrap();
            }),
        ];
        for (kind, reason, break_it) in cases {
            let dir = project();
            let path = sheet(dir.path());
            let place = |lib_id: &str| {
                json!({
                    "schematic": path, "lib_id": lib_id, "reference": "TP1", "x": 50.8, "y": 50.8
                })
            };
            let (is_error, body) = call(
                "add_schematic_component",
                dir.path(),
                place("Base:TestPoint"),
            )
            .await;
            assert!(!is_error, "{body}");
            break_it(dir.path());
            let before = std::fs::read(&path).unwrap();
            let id = "Parts:TestPoints/TP-001";
            let replace = json!({"schematic": path, "reference": "TP1", "new_lib_id": id});
            for (tool, arguments) in [
                ("add_schematic_component", place(id)),
                ("replace_component", replace),
            ] {
                let (is_error, body) = call(tool, dir.path(), arguments).await;
                assert!(is_error, "{tool}: {body}");
                assert_eq!(body["error"]["kind"], kind, "{tool}: {body}");
                assert!(
                    body["message"].as_str().unwrap().contains(reason),
                    "{tool}: {body}"
                );
            }
            let entry = json!({"lib_id": id, "reference": "TP2", "x": 101.6, "y": 50.8});
            let batch = json!({"schematic": path, "components": [entry]});
            let (is_error, body) = call("batch_place_components", dir.path(), batch).await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(body["failures"][0]["kind"], kind, "{body}");
            assert!(body["failures"][0].to_string().contains(reason), "{body}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{reason}");

            let good =
                json!({"lib_id": "Base:TestPoint", "reference": "TP3", "x": 152.4, "y": 50.8});
            let batch = json!({"schematic": path, "components": [entry, good]});
            let (is_error, body) = call("batch_place_components", dir.path(), batch).await;
            assert!(!is_error, "{body}");
            assert_eq!(body["placed_count"], 1, "{body}");
            assert_eq!(body["failures"][0]["kind"], kind, "{body}");
        }
    }
}
