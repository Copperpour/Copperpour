### Symbol placement uses only libraries KiCad's configuration enables (patch release)

Placing a symbol (`add_schematic_component`, `add_power_symbol`, `replace_component`, the
batch placements and the templates) now resolves its library as KiCad does. A library
whose row in the project's or the global `sym-lib-table` is `(disabled)` is not used, and
the last row of a nickname decides: the project's over the global one, and within one
table a later row over an earlier one or a nested table's. The winning row replaces the
others, so a symbol the project's library lacks is no longer taken from the library the
global row names. A row of a nested table KiCad cannot write, such as the stock table
under the install, is disabled when KiCad's `kicad.json` says so (`libraries.overrides`,
where KiCad's dialog stores the Active box for such a table). A disabled library is
refused also for a symbol the schematic already embeds; a library no table lists still
lends its embedded definition, as before. When a global table exists, a library neither
table lists is no longer looked up in KiCad's installed libraries; that lookup stays for a
machine without a global table. Before, such a placement succeeded, and KiCad's ERC then
reported the symbol as `lib_symbol_issues` (#918).

The refusal names the reason and the way out. A disabled library (`Library 'power' is
disabled in <path>/sym-lib-table`) is enabled in KiCad's Preferences > Manage Symbol
Libraries; `register_symbol_library` leaves an existing row as it is. A library no table
lists is registered with `register_symbol_library`, or replaced by one the project's
configuration lists. `search_symbols` takes one row per nickname, the project's over the
global one, and lists no symbol from a disabled library; the libraries of a disabled
nested `(type "Table")` row are left out everywhere. `list_footprint_libraries` reports
each library's `disabled` flag. In both library listings (`list_symbol_libraries`,
`list_footprint_libraries`), a row `kicad.json` disables also carries `disabled_by`, the
path of that `kicad.json`. Reading a symbol by `lib_id` (`get_symbol_info`, `copy_symbol`)
still finds it in a library whose row is disabled, and in the installed libraries, as
before: only placing from such a library is refused. When one table lists a nickname more
than once, such a read now tries the last row's file first, the row that decides as above;
before, it tried the first row's. The project's rows still come before the global ones.
