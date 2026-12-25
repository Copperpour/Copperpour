//! Extension-point trait for reading the SQLite database behind a KiCad
//! database library (`.kicad_dbl`), so the library crates stay free of
//! `rusqlite` and the `dblib` feature.

use super::{ContextFlavor, ContextInternals, ToolContext};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// Why no database is read in a build without the `dblib` feature.
pub const DBLIB_NOT_IN_THIS_BUILD: &str =
    "this build of Copperpour cannot read database libraries (built without the 'dblib' feature)";

/// One row of a library's table, each column's value as KiCad reads it: text,
/// empty for NULL.
pub type DatabaseRow = HashMap<String, String>;

/// Opens the databases of database libraries, read-only.
pub trait DbLibProvider: Send + Sync {
    /// The error is of kind `NotFound` when there is no such file, and names
    /// no path: a path can come from a connection string that holds a password.
    /// `native` is whether KiCad reads the file itself instead of through
    /// ODBC, which reads numbers differently.
    fn open(&self, database: &Path, native: bool) -> io::Result<Box<dyn DbLibConnection>>;
}

/// A database open for reading. Table and column names are quoted and values
/// bound, so any name a `.kicad_dbl` holds is safe to pass.
pub trait DbLibConnection {
    /// The row of `table` whose `key_column` is `key`.
    fn row(&self, table: &str, key_column: &str, key: &str) -> Result<Option<DatabaseRow>, String>;

    /// Pass each row of `table` that has a key to `visit`, in the order of the
    /// keys, until it returns false: the key, then the values of the columns in
    /// `columns` that the table has, each once and in the table's order.
    fn visit_rows(
        &self,
        table: &str,
        key_column: &str,
        columns: &[&str],
        visit: &mut dyn FnMut(&str, &[String]) -> bool,
    ) -> Result<(), String>;
}

/// The `dblib_sources` setting: by a library's nickname, the path or connection
/// string of the database to read instead of the one its `.kicad_dbl` names.
/// It can hold a password, so it has no `Debug`.
#[derive(Default)]
pub struct DbLibSources(pub HashMap<String, String>);

/// What a tool reads database libraries with.
pub struct Databases {
    pub provider: &'static dyn DbLibProvider,
    pub sources: Arc<DbLibSources>,
}

impl Databases {
    pub fn of<F: ContextFlavor>(ctx: &ToolContext<F>) -> Self {
        Self {
            provider: F::dblib_provider(),
            sources: ctx.get_or_init_extension(),
        }
    }
}

/// Fallback provider used when no database backend is compiled in.
#[derive(Debug, Default)]
pub struct NoopDbLibProvider;

impl DbLibProvider for NoopDbLibProvider {
    fn open(&self, _database: &Path, _native: bool) -> io::Result<Box<dyn DbLibConnection>> {
        Err(io::Error::other(DBLIB_NOT_IN_THIS_BUILD))
    }
}
