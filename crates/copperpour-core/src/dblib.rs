//! SQLite backend for KiCad database libraries (#139). The database is opened
//! read-only: nothing here can write to it.

use copperpour_tool_api::tools::dblib::{DatabaseRow, DbLibConnection, DbLibProvider};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) struct SqliteDbLibProvider;

impl DbLibProvider for SqliteDbLibProvider {
    fn open(&self, database: &Path, native: bool) -> io::Result<Box<dyn DbLibConnection>> {
        // SQLite keeps the log beside the file a symbolic link names.
        let database = &std::fs::canonicalize(database)?;
        let at_open = state(database);
        let immutable = match write_ahead_log(database) {
            WriteAheadLog::Unused | WriteAheadLog::Shared => false,
            WriteAheadLog::Empty => true,
            WriteAheadLog::LeftOver => {
                return Err(io::Error::other(
                    "its -wal file holds changes that no program has merged into it; open and \
                     close it in the program that writes it",
                ));
            }
        };
        let open = || {
            // A name that is no text would become another file's in the URI.
            let path = database.to_str();
            let uri = || path.ok_or_else(|| rusqlite::Error::InvalidPath(database.clone()));
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = match immutable {
                true => Connection::open_with_flags(
                    immutable_uri(uri()?),
                    flags | OpenFlags::SQLITE_OPEN_URI,
                )?,
                false => Connection::open_with_flags(database, flags)?,
            };
            connection.pragma_update(None, "query_only", "ON")?;
            // SQLite opens any file; reading the schema shows it is a database.
            connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
            Ok(connection)
        };
        open()
            .map(|connection| {
                let frozen = immutable.then(|| (database.clone(), at_open));
                Box::new(SqliteDbLib {
                    connection,
                    native,
                    frozen,
                }) as Box<dyn DbLibConnection>
            })
            // The full error names the path, which comes from a connection
            // string that can hold a password.
            .map_err(|error: rusqlite::Error| match error.sqlite_error() {
                Some(error) => io::Error::other(error.to_string()),
                None => io::Error::other("SQLite cannot use its path"),
            })
    }
}

/// The state of a database's write-ahead log, whose rows are not yet in the
/// database file. SQLite creates the `-wal` and `-shm` files of a database
/// that uses one even to read it, unless it is opened as immutable, which
/// skips the log: only for a log that holds nothing.
enum WriteAheadLog {
    /// The database keeps none, or is no database.
    Unused,
    /// Every row is in the database file.
    Empty,
    /// It holds rows, and SQLite can read them without creating a file.
    Shared,
    /// It holds rows, and reading them would create the `-shm` file.
    LeftOver,
}

/// The file beside `database` whose name has `suffix` added.
fn beside(database: &Path, suffix: &str) -> Option<std::fs::Metadata> {
    let mut path = database.as_os_str().to_owned();
    path.push(suffix);
    std::fs::metadata(path).ok()
}

/// The size and modified time of a database and of its write-ahead log, if
/// that holds anything: a program that writes to the database changes one.
type State = [Option<(u64, SystemTime)>; 2];

fn state(database: &Path) -> State {
    ["", "-wal"].map(|suffix| {
        let file = beside(database, suffix).filter(|file| file.len() > 0)?;
        Some((file.len(), file.modified().ok()?))
    })
}

fn write_ahead_log(database: &Path) -> WriteAheadLog {
    // Byte 19 of the database is its format's read version: 2 for such a log.
    let read_version = || {
        let mut header = [0; 20];
        std::fs::File::open(database)?.read_exact(&mut header)?;
        std::io::Result::Ok(header[19])
    };
    match beside(database, "-wal").map(|log| log.len()) {
        Some(0) => WriteAheadLog::Empty,
        Some(_) if beside(database, "-shm").is_some() => WriteAheadLog::Shared,
        Some(_) => WriteAheadLog::LeftOver,
        None if matches!(read_version(), Ok(2)) => WriteAheadLog::Empty,
        None => WriteAheadLog::Unused,
    }
}

/// The SQLite URI that opens `database`, a canonical path, as immutable.
/// Windows spells such a path `\\?\C:\...` or `\\?\UNC\server\share\...`,
/// which the URI holds as `/C:/...` or `//server/share/...`.
fn immutable_uri(database: &str) -> String {
    let path = match database.strip_prefix(r"\\?\") {
        Some(path) => match path.strip_prefix(r"UNC\") {
            Some(share) => format!("//{share}"),
            None => format!("/{path}"),
        }
        .replace('\\', "/"),
        None => database.to_owned(),
    };
    let path = path
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    format!("file://{path}?immutable=1")
}

struct SqliteDbLib {
    connection: Connection,
    /// KiCad 11's `SQLITE_BACKEND` reads each number as SQLite stores it, as
    /// [`text_of`] does for a column that holds no floating-point numbers.
    native: bool,
    /// A database opened as immutable, and its state then.
    frozen: Option<(PathBuf, State)>,
}

/// `name` as an SQL identifier.
fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `column` of `table`, both quoted. SQLite reads a quoted name that is no
/// column as a string unless its table qualifies it.
fn column_of(table: &str, column: &str) -> String {
    format!("{}.{}", identifier(table), identifier(column))
}

/// Whether the SQLite ODBC driver reports a column declared as `declared` as
/// one of floating-point numbers (`mapsqltype`, `sqlite3odbc.c`, 0.99991).
fn is_float(declared: &str) -> bool {
    let declared = declared.to_ascii_lowercase();
    ["numeric", "float", "double", "real"]
        .iter()
        .any(|name| declared.starts_with(name))
}

/// A value as KiCad reads it: through ODBC, a number of a floating-point column
/// as [`number_text`], anything else as text
/// (`DATABASE_CONNECTION::SelectOne`, `common/database/database_connection.cpp`,
/// 10.0.8).
fn text_of(value: ValueRef<'_>, float: bool, kicad_11: bool) -> String {
    match value {
        ValueRef::Null => String::new(),
        ValueRef::Integer(integer) if float => number_text(integer as f64, kicad_11),
        ValueRef::Real(real) if float => number_text(real, kicad_11),
        ValueRef::Integer(integer) => integer.to_string(),
        ValueRef::Real(real) => number_text(real, true),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            String::from_utf8_lossy(bytes).into_owned()
        }
    }
}

fn runs_kicad_11() -> bool {
    copperpour_tool_api::kicad_install::running_version()
        .is_some_and(|(major, minor)| (major, minor) >= (10, 99))
}

/// A floating-point number as the KiCad this server runs against writes it:
/// KiCad 10 as C's `%G`, KiCad 11 as `fmt`'s `{}`, the shortest text that
/// reads back the same (`DatabaseValueToString`,
/// `common/database/database_value.cpp`). An unknown KiCad is taken as 10.
/// SQLite stores no NaN.
fn number_text(value: f64, kicad_11: bool) -> String {
    let (scientific, exponent_from) = match kicad_11 {
        true => (format!("{value:e}"), 16),
        // Rounded to six digits first: 999999.9 is 1E+06.
        false => (format!("{value:.5e}"), 6),
    };
    let Some((digits, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let exponent: i32 = exponent.parse().unwrap_or_default();
    let trimmed = |digits: &str| match digits.contains('.') {
        true => digits
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
        false => digits.to_owned(),
    };
    if (-4..exponent_from).contains(&exponent) {
        return match kicad_11 {
            true => value.to_string(),
            false => trimmed(&format!("{value:.*}", (5 - exponent) as usize)),
        };
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    let marker = if kicad_11 { 'e' } else { 'E' };
    format!(
        "{}{marker}{sign}{:02}",
        trimmed(digits),
        exponent.unsigned_abs()
    )
}

impl SqliteDbLib {
    /// What was read, unless another program changed an immutable database
    /// meanwhile: SQLite does not notice, and can miss rows or mix old and new.
    fn settled<T>(&self, read: rusqlite::Result<T>) -> Result<T, String> {
        match &self.frozen {
            Some((database, at_open)) if state(database) != *at_open => {
                Err("another program changed the database meanwhile; try again".to_owned())
            }
            _ => read.map_err(|error| error.to_string()),
        }
    }

    /// The columns of `table`, each with whether KiCad reads it as
    /// floating-point numbers.
    fn columns(&self, table: &str) -> rusqlite::Result<Vec<(String, bool)>> {
        self.connection
            .prepare("SELECT name, type FROM pragma_table_xinfo(?1) WHERE hidden <> 1")?
            .query_map([table], |column| {
                let float = !self.native && is_float(&column.get::<_, String>(1)?);
                Ok((column.get(0)?, float))
            })?
            .collect()
    }

    fn find_row(
        &self,
        table: &str,
        key_column: &str,
        key: &str,
    ) -> rusqlite::Result<Option<DatabaseRow>> {
        let columns = self.columns(table)?;
        let kicad_11 = runs_kicad_11();
        self.connection
            .prepare(&format!(
                "SELECT * FROM {} WHERE {} = ?1 LIMIT 1",
                identifier(table),
                column_of(table, key_column)
            ))?
            .query_row([key], |row| {
                columns
                    .iter()
                    .map(|(column, float)| {
                        let value = row.get_ref(column.as_str())?;
                        Ok((column.clone(), text_of(value, *float, kicad_11)))
                    })
                    .collect()
            })
            .optional()
    }

    fn each_row(
        &self,
        table: &str,
        key_column: &str,
        columns: &[&str],
        visit: &mut dyn FnMut(&str, &[String]) -> bool,
    ) -> rusqlite::Result<()> {
        let mut present = self.columns(table)?;
        present.retain(|(name, _)| columns.contains(&name.as_str()));
        let kicad_11 = runs_kicad_11();
        let key = column_of(table, key_column);
        let selected: String = present
            .iter()
            .map(|(name, _)| format!(", {}", column_of(table, name)))
            .collect();
        let mut statement = self.connection.prepare(&format!(
            "SELECT {key}{selected} FROM {} WHERE {key} IS NOT NULL ORDER BY {key}",
            identifier(table)
        ))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let values = present
                .iter()
                .enumerate()
                .map(|(at, (_, float))| Ok(text_of(row.get_ref(at + 1)?, *float, kicad_11)))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !visit(&text_of(row.get_ref(0)?, false, false), &values) {
                break;
            }
        }
        Ok(())
    }
}

impl DbLibConnection for SqliteDbLib {
    fn row(&self, table: &str, key_column: &str, key: &str) -> Result<Option<DatabaseRow>, String> {
        self.settled(self.find_row(table, key_column, key))
    }

    fn visit_rows(
        &self,
        table: &str,
        key_column: &str,
        columns: &[&str],
        visit: &mut dyn FnMut(&str, &[String]) -> bool,
    ) -> Result<(), String> {
        self.settled(self.each_row(table, key_column, columns, visit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KiCad 10's texts are C's `printf("%G")`, KiCad 11's are `fmt`'s
    /// `format("{}")`.
    #[test]
    fn numbers_read_as_kicad_writes_them() {
        for (value, kicad_10, kicad_11) in [
            (0.0, "0", "0"),
            (1.0, "1", "1"),
            (-0.5, "-0.5", "-0.5"),
            (0.0001, "0.0001", "0.0001"),
            (0.00001, "1E-05", "1e-05"),
            (999999.9, "1E+06", "999999.9"),
            (1234567.0, "1.23457E+06", "1234567"),
            (1e16, "1E+16", "1e+16"),
        ] {
            assert_eq!(number_text(value, false), kicad_10);
            assert_eq!(number_text(value, true), kicad_11);
        }
    }

    /// The column's declared type decides how a number reads, not how SQLite
    /// stores it: a whole number in a NUMERIC column is stored as an integer.
    #[test]
    fn only_floating_point_columns_read_as_such_numbers() {
        for (value, float, text) in [
            (ValueRef::Integer(1234567), true, "1.23457E+06"),
            (ValueRef::Integer(1234567), false, "1234567"),
            (ValueRef::Real(0.12345678), true, "0.123457"),
            (ValueRef::Real(0.12345678), false, "0.12345678"),
        ] {
            assert_eq!(text_of(value, float, false), text);
        }
    }

    /// The forms of KiCad 11's `SQLITE_BACKEND` for a drive and a share.
    #[test]
    fn a_path_of_any_system_becomes_a_uri() {
        for (path, uri) in [
            ("/home/a b/50%#?.db", "file:///home/a b/50%25%23%3f.db"),
            (r"\\?\C:\a b\50%#.db", "file:///C:/a b/50%25%23.db"),
            (r"\\?\UNC\server\share\a.db", "file:////server/share/a.db"),
        ] {
            assert_eq!(immutable_uri(path), format!("{uri}?immutable=1"));
        }
    }

    /// Opened as immutable, a database that another program is changing would
    /// be read without its locks.
    #[test]
    fn a_database_without_a_write_ahead_log_is_not_immutable() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("parts.sqlite");
        assert!(matches!(write_ahead_log(&database), WriteAheadLog::Unused));
        let connection = Connection::open(&database).unwrap();
        connection.execute_batch("CREATE TABLE T (A)").unwrap();
        assert!(matches!(write_ahead_log(&database), WriteAheadLog::Unused));
    }

    /// A link may lead to a name that is no text. macOS allows no such name.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_database_whose_name_is_no_text_opens_no_other() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join(std::ffi::OsStr::from_bytes(b"\xff"));
        for file in [&real, &dir.path().join("\u{fffd}")] {
            let database = Connection::open(file).unwrap();
            database.pragma_update(None, "journal_mode", "WAL").unwrap();
            database.execute_batch("CREATE TABLE t (a)").unwrap();
        }
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(real, &link).unwrap();
        let refused = SqliteDbLibProvider.open(&link, false).err().unwrap();
        assert_eq!(refused.to_string(), "SQLite cannot use its path");
    }

    /// Opened as immutable, a database is read without noticing changes.
    #[test]
    fn a_database_changed_while_it_is_read_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("parts.sqlite");
        let writer = Connection::open(&database).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL; CREATE TABLE T (A); INSERT INTO T VALUES ('1')",
            )
            .unwrap();
        drop(writer);
        // Older than any change below, however coarse the file system's clock.
        std::fs::File::options()
            .write(true)
            .open(&database)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        let reader = SqliteDbLibProvider.open(&database, false).unwrap();
        assert!(reader.row("T", "A", "1").unwrap().is_some());

        // A program that only reads it leaves an empty log.
        let writer = Connection::open(&database).unwrap();
        writer.query_row("SELECT A FROM T", [], |_| Ok(())).unwrap();
        assert!(dir.path().join("parts.sqlite-wal").exists());
        assert!(reader.row("T", "A", "1").unwrap().is_some());

        writer.execute("INSERT INTO T VALUES ('2')", []).unwrap();
        let changed = |reader: &dyn DbLibConnection| {
            let row = reader.row("T", "A", "2").unwrap_err();
            let rows = reader.visit_rows("T", "A", &[], &mut |_, _| true);
            for error in [row, rows.unwrap_err()] {
                assert!(error.contains("try again"), "{error}");
            }
        };
        // In the log alone, then merged.
        changed(reader.as_ref());
        drop(writer);
        changed(reader.as_ref());
    }
}
