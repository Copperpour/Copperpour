### The `dblib_sources` setting names a database library's SQLite file (minor release)

Issue #139 (part 4). Server configuration (`copperpour.toml` or `settings.json`) now
accepts an optional `dblib_sources` table mapping a KiCad symbol-library nickname (exact
case) to its SQLite file path or SQLite ODBC connection string. All six database-library
tools (`search_symbols`, `get_symbol_info`, `add_schematic_component`,
`batch_place_components`, `replace_component`, `update_symbols_from_library`) read that
file instead of the `.kicad_dbl`'s `source`, without falling back; `.kicad_dbl` is still
read for tables, keys, fields, and number format. See
[Database library SQLite files](../CONFIGURATION.md#database-library-sqlite-files).

For an invalid `dblib_sources` entry (naming `dblib_sources` as the fault),
`get_symbol_info`, `add_schematic_component`, and `replace_component` return
`plan_blocked` (relative path, non-SQLite driver, missing `Driver` or `Database`, or a
missing file behind `${KIPRJMOD}` or a KiCad path variable) or `file_not_found` (missing
file, naming `.kicad_dbl` in `error.path`); `batch_place_components` reports it on the
entry in `failures` (`plan_blocked` when every entry is refused); `search_symbols` reports
it as text in `warnings` while returning other libraries' matches;
`update_symbols_from_library` reports it as text in `errors`. Without an entry, refusals
about finding a database append a hint naming `dblib_sources` for that library. A
non-table or non-string `dblib_sources` prevents startup without quoting its value. TOML
configuration parse errors now report the line number and reason without printing the
faulty line, because any line can hold a password.

Callers parsing startup TOML errors should no longer expect the offending source line in
the message. Users who set `dblib_sources` must restart the server after changes and
verify the path matches what KiCad opens, since Copperpour does not compare the two.
