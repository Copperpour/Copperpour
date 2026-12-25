### Schematic placement tools place SQLite database-library symbols (minor release)

Issue #139 (part 2). `add_schematic_component`, `batch_place_components`,
`replace_component`, and `update_symbols_from_library` now accept a SQLite
database-library row's `lib_id` (such as `Parts:Resistors/RES-001`) and embed the
flattened symbol KiCad builds from the row: value, footprint, fields, keywords, footprint
filters, and exclude-from settings. Mapped fields follow `visible_on_add` and `show_name`,
and `inherit_properties` keeps how an existing field is shown on the library symbol.
Multi-unit symbols work as for ordinary libraries: each unit is placed with `unit`, all
units of a row share one embedded symbol, and a missing unit is refused.

`update_symbols_from_library` reads the database row again and refreshes the embedded
symbol without changing placed symbols' own field text. For every library, not only
database libraries, placed symbols now also show a field's name when the library symbol
sets `(show_name yes)`, matching KiCad.

When a database library or row cannot be used, the refusal carries the same reason as
`get_symbol_info` instead of reporting only that the symbol could not be resolved:
`file_not_found` (missing or unreadable `.kicad_dbl`, or missing database file),
`malformed_file`, or `plan_blocked` (all other database refusals, a row naming another
database-library symbol, a key no row has where `get_symbol_info` returns
`invalid_argument`, or a `lib_id` spelling a key with a character a KiCad name cannot
hold, such as `TP:002` instead of `TP_002`, which `get_symbol_info` accepts; the refusal
names the `lib_id` to use). `add_schematic_component` and `replace_component` leave the
sheet unchanged; `batch_place_components` reports the refusal on that entry while still
placing valid entries (writing nothing when every entry is refused); and
`update_symbols_from_library` lists it in `errors` while refreshing other symbols and
keeping the refused symbol's embedded definition.

When the sheet already embeds `lib_id`, `add_schematic_component`,
`batch_place_components`, and `replace_component` reuse that embedded copy without reading
the database, as for ordinary libraries (the first two still refuse a disabled library).
They therefore still place it even when the database is unavailable or the row changed;
call `update_symbols_from_library` to read the row again.

Limits: if a table maps `footprint_filters` and a row's cell is empty, the symbol is
placed, but KiCad 10.0.9 and 11.0.0-rc1 ERC reports `lib_symbol_mismatch` because KiCad
keeps an empty filter entry a saved sheet cannot hold; fill the cell or leave the column
unmapped to avoid it. Other databases, `copy_symbol` and `add_power_symbol` with a
database `lib_id`, and builds without `dblib` remain unsupported.

Callers inspecting placement failures should handle `file_not_found`, `malformed_file`,
and `plan_blocked` for database-library `lib_id` values: `add_schematic_component` and
`replace_component` return those kinds directly; `batch_place_components` reports them per
entry in `failures` (and returns `plan_blocked` for the whole call when every entry is
refused, or `invalid_argument` when every entry is `invalid_argument`); and
`update_symbols_from_library` reports only the reason string in `errors`.
