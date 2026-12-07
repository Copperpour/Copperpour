### Symbol placement uses only libraries KiCad's configuration enables (patch release)

Placing a symbol (`add_schematic_component`, `add_power_symbol`, `replace_component`, the
batch placements and the templates) now resolves its library as KiCad does. A library
whose row in the project's or the global `sym-lib-table` is `(disabled)` is not used,
and the project's row decides when both tables name the library. When a global table
exists, a library neither table lists is no longer looked up in KiCad's installed
libraries; that lookup stays for a machine without a global table. Before, such a
placement succeeded, and KiCad's ERC then reported the symbol as `lib_symbol_issues`
(#918).

The refusal names the reason, for example `Library 'power' is disabled in
<path>/sym-lib-table`. Enable the library in KiCad's Preferences > Manage Symbol
Libraries, register it with `register_symbol_library`, or use a library the project's
configuration lists. `search_symbols` no longer lists symbols from a disabled library,
and the libraries of a disabled nested `(type "Table")` row are left out everywhere.
`list_footprint_libraries` reports each library's `disabled` flag. Reading a symbol
by `lib_id` (`get_symbol_info`) still finds it in a disabled library, and in the
installed libraries, as before: only placing from such a library is refused.
