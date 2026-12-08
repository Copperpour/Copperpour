### Symbol placement uses only libraries KiCad's configuration enables (patch release)

Placing a symbol (`add_schematic_component`, `add_power_symbol`, `replace_component`, the
batch placements and the templates) now resolves its library as KiCad does. A library
whose row in the project's or the global `sym-lib-table` is `(disabled)` is not used, and
the project's row decides when both tables name the library: it replaces the global row,
so a symbol the project's library lacks is no longer taken from the library the global row
names. A disabled library is refused also for a symbol the schematic already embeds; a
library no table lists still lends its embedded definition, as before. When a global table
exists, a library neither table lists is no longer looked up in KiCad's installed
libraries; that lookup stays for a machine without a global table. Before, such a
placement succeeded, and KiCad's ERC then reported the symbol as `lib_symbol_issues`
(#918).

The refusal names the reason and the way out. A disabled library (`Library 'power' is
disabled in <path>/sym-lib-table`) is enabled in KiCad's Preferences > Manage Symbol
Libraries; `register_symbol_library` leaves an existing row as it is. A library no table
lists is registered with `register_symbol_library`, or replaced by one the project's
configuration lists. `search_symbols` takes one row per nickname, the project's over the
global one, and lists no symbol from a disabled library; the libraries of a disabled
nested `(type "Table")` row are left out everywhere.
`list_footprint_libraries` reports each library's `disabled` flag. Reading a symbol
by `lib_id` (`get_symbol_info`) still finds it in a disabled library, and in the
installed libraries, as before: only placing from such a library is refused.
