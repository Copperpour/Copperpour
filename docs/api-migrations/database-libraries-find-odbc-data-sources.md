### SQLite database libraries can name an ODBC data source (minor release)

Issue #139 (part 3). A `.kicad_dbl` with an empty `connection_string` and a `dsn` naming
an ODBC data source now works in `search_symbols`, `get_symbol_info`,
`add_schematic_component`, `batch_place_components`, `replace_component`, and
`update_symbols_from_library` when that data source uses a SQLite driver. No tool,
argument, setting, or response key changes.

Lookup order (user before system): on Windows, `HKEY_CURRENT_USER\Software\ODBC\ODBC.INI`
then 64-bit `HKEY_LOCAL_MACHINE\Software\ODBC\ODBC.INI`; on Linux and macOS, `$ODBCINI`
(or `.odbc.ini` in the account's home folder), then `odbc.ini` in `$ODBCSYSINI` (or `/etc`
or `/etc/unixODBC` on Linux, `/opt/homebrew/etc` on Apple-chip Macs, `/usr/local/etc` on
Intel Macs). Only `Driver` (containing `sqlite`, case-insensitive) and `Database` (a whole
path, without `%` on Windows) are read. The driver, database path, user name, and password
are never shown or logged; the `dsn` is shown unless it has `=`, `;`, `@`, or U+FFFD.

Refusals about a found entry say whether it is the user or system one. `get_symbol_info`,
`add_schematic_component`, and `replace_component` return refusals directly
(`file_not_found` with the `.kicad_dbl` in `error.path` for a missing database file;
`plan_blocked` below); `batch_place_components` puts them on the entry in `failures`
(returning `plan_blocked` when every entry is refused); `search_symbols` gives them as
text in `warnings`; `update_symbols_from_library` gives them as text in `errors`.

`plan_blocked` covers: name not found (listing where it looked, or a 32-bit-only system
entry on Windows); on Linux and macOS, `ODBCSEARCH` set to `ODBC_USER_DSN` or
`ODBC_SYSTEM_DSN` (unixODBC then reads only the user's or system's list; unset it, or name
`Driver` and `Database` in `connection_string`; other values are ignored, as unixODBC
does); a Linux system entry when both `/etc/odbc.ini` and `/etc/unixODBC/odbc.ini` exist,
even if only one holds the name (KiCad reads only one and Copperpour cannot tell which;
remove the file KiCad does not read, or name `Driver` and `Database` in
`connection_string`); a data source name containing U+FFFD (non-UTF-8 bytes in `odbc.ini`
would read the same); missing `Driver` or `Database`; another driver; a non-whole path (or
`%` on Windows); a `Database` path that is not valid Unicode text, or (for any
`.kicad_dbl` source) a database in write-ahead-log mode with an empty or absent `-wal`
file whose real file name, such as behind a symbolic link, is not valid Unicode text; an
unreadable `odbc.ini` (names the file and reason without falling through from the user
file); a line over 999 bytes in `odbc.ini` (unixODBC reads the rest as a new line; shorten
it; checked on the user file, and the system file when the user file has no entry); a
read-only user file (KiCad's ODBC manager ignores `Database` there; make it writable, or
use `connection_string`); or indented lines in a system `odbc.ini` that change the entry
(KiCad's unixODBC reads those only when the user file is not writable; remove leading
spaces or tabs). Indented lines in the user file are read as KiCad does, except when the
first section header of an `odbc.ini` is indented: KiCad's unixODBC and Copperpour both
skip that whole file (remove the spaces or tabs before it).

Limits: `DSN=` or `FILEDSN=` in `connection_string` (it must hold both `Driver` and
`Database` itself), a driver alias without `sqlite` in its name, other databases,
`ODBCINI`/`ODBCSYSINI`/`ODBCSEARCH` set for only one of KiCad or Copperpour, and system
files inside KiCad's Flatpak are not supported. On Linux, when only one of `/etc/odbc.ini`
and `/etc/unixODBC/odbc.ini` exists, Copperpour reads it even if KiCad's unixODBC was
built for the other path (KiCad then finds no data source, never another database).
