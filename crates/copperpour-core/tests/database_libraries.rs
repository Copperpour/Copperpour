//! `get_symbol_info` and `search_symbols` on a KiCad database library
//! (`.kicad_dbl`) over SQLite (#139), served.

use copperpour_core::{mcp::handler::McpHandler, tools::ServerConfig};
use serde_json::{Value, json};
use std::path::Path;

/// The fixture project, with the database `parts.sql` makes.
fn project() -> tempfile::TempDir {
    // No test of this binary reads the user's KiCad settings once a folder
    // that is not there takes their place.
    static NO_SETTINGS: std::sync::Once = std::sync::Once::new();
    NO_SETTINGS.call_once(|| {
        let nowhere = tempfile::tempdir().unwrap().path().join("kicad");
        // SAFETY: every test calls this first and waits here until it is done.
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", nowhere) };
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

async fn call(tool: &str, project: &Path, mut arguments: Value) -> (bool, Value) {
    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    if arguments.get("library_path").is_none() {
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
    for reason in [&body["message"], &found["warnings"][0]] {
        assert!(
            reason.as_str().unwrap().contains("'dblib' feature"),
            "{reason}"
        );
    }
}

#[cfg(feature = "dblib")]
mod sqlite {
    use super::*;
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
            test_points["fields"] = json!([{"column": "MPN", "name": "ki_description"}]);
        });
        let (is_error, read) = info(dir.path(), "TP-001").await;
        assert!(!is_error, "{read}");
        assert_eq!(read["properties"]["Description"], "KS-5015", "{read}");
        assert!(read["properties"].get("ki_description").is_none(), "{read}");
        assert_eq!(ids(&search(dir.path(), "dt33").await), ["Parts:33"]);

        // A table without a name or a footprints column.
        let dir = project();
        edit(dir.path(), |settings| {
            settings["libraries"][0]["name"] = json!("");
            settings["libraries"][0]["footprints"] = json!("");
        });
        let (is_error, read) = info(dir.path(), "TP_002").await;
        assert!(!is_error, "{read}");
        // Its field mapped to the footprint still sets it.
        let footprint = "TestPoint:TestPoint_Pad_D1.0mm";
        assert_eq!(read["properties"]["Footprint"], footprint, "{read}");
    }

    /// A library that cannot be used is refused with the reason, which a
    /// search gives as a warning beside the other libraries' matches.
    #[tokio::test]
    async fn an_unusable_library_says_why() {
        type Break = fn(&Path);
        let cases: [(&str, &str, Break); 7] = [
            ("file_not_found", "cannot be read", |project| {
                std::fs::remove_file(project.join("parts.kicad_dbl")).unwrap();
            }),
            ("malformed_file", "not a valid .kicad_dbl", |project| {
                std::fs::write(project.join("parts.kicad_dbl"), "{").unwrap();
            }),
            ("plan_blocked", "names an ODBC data source", |project| {
                edit(project, |settings| {
                    settings["source"] = json!({"type": "odbc", "dsn": "Parts DB"});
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
}
