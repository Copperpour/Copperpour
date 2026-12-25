### `search_symbols` and `get_symbol_info` read SQLite database libraries (minor release)

Issue #139 (part 1, read-only). `get_symbol_info` now resolves `lib_id` values from SQLite
database libraries (`.kicad_dbl`, type `Database`), such as `Parts:Resistors/RES-001`, and
returns the symbol KiCad builds from the row instead of `malformed_file`. Those responses
omit `revision` because no `.kicad_sym` file holds the symbol for `set_symbol_graphics`.

`search_symbols` now searches database library rows by shown name and mapped columns
(symbol, description, keywords, fields), ignoring case. Unreadable database libraries are
listed with their reason in a new `warnings` array (omitted when empty); other libraries'
matches are still returned. `search_symbols` skips libraries marked `(hidden)` and hidden
nested tables; `get_symbol_info` still reads hidden libraries by `lib_id`.

`list_symbol_libraries` and `list_footprint_libraries` rows now include `hidden` beside
`disabled`. Supported sources are read-only SQLite files via `connection_string` (SQLite
`Driver` and `Database`), an ODBC data source (`dsn`), or KiCad 11's `"type": "sqlite"`
with `path`; `dblib_sources` in the server configuration can name the file instead. No
refusal, warning, or log line quotes `source` except a data source name without `=`, `;`,
or `@`; messages name the library and its `.kicad_dbl` file instead.

The database file is never written, and no file is created unless a writing program closes
in the brief window between the check and the first read, in which case SQLite can leave
an empty `-wal` file and its `-shm` index file without losing any row. When another
program has a write-ahead-log database open, SQLite notes readers in the `-shm` file that
program made and rows still in `-wal` are read; without `-shm`, an unmerged `-wal` is
refused.

When a database in write-ahead-log mode has an empty or absent `-wal` file, it is opened
as immutable and the size and modified time of the database file (and of `-wal` if not
empty; an empty `-wal` appearing is ignored) are rechecked after each read; a concurrent
change discards the read and is refused (`plan_blocked` in `get_symbol_info`, a warning in
`search_symbols`).

Refusal kinds in `get_symbol_info`: `file_not_found` for a missing or unreadable
`.kicad_dbl`, or a missing database file (with `error.path` naming the `.kicad_dbl` file
so the database path is never shown); `malformed_file` for an invalid `.kicad_dbl`;
`plan_blocked` for an unreadable database file, an unusable ODBC data source, other
drivers, missing table/column/base symbol, `;`-separated KiCad 11 multi-symbol rows,
unmerged `-wal` without `-shm`, a concurrent change during an immutable read, or builds
without `dblib`; `invalid_argument` for a missing key.

Limits: other databases and builds without the default `dblib` feature are not supported
yet; KiCad 11 pin-map columns are ignored.

Callers should treat `revision` in `get_symbol_info` as optional, check `warnings` in
`search_symbols` when present, and call `get_symbol_info` by `lib_id` for hidden
libraries.
