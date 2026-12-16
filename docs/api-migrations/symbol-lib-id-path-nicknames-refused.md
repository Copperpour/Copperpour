### A symbol `lib_id` whose library is a path no longer resolves through the install (patch release)

A `lib_id` library nickname names a library table row. After the library
tables, symbol lookups also tried `<nickname>.kicad_sym` and
`<nickname>.kicad_symdir` in KiCad's installed symbol directories. A nickname
such as `../libs/MyParts` or `/home/me/libs/MyParts` could therefore name a
library anywhere on disk (#1591). The install lookup now requires one normal
path component and rejects `/`, `\`, `:` and NUL on every platform. Exact
library table matches still work. Placement validates units against the
embedded definition when the schematic already has one.

Where such a `lib_id` resolved only through the install, it is now refused as a
library that does not resolve. Without a global `sym-lib-table`,
`add_schematic_component`, `replace_component`, `apply_template`,
`add_power_symbol` and `batch_add_power_symbol` return the existing
`plan_blocked` "Could not resolve or prepare library symbol" refusal before
writing. `batch_place_components` reports that entry as `plan_blocked` in
`failures` and still places the other entries, and
`update_symbols_from_library` lists it under `errors` and still refreshes the
others. With or without a global table, `get_symbol_info` returns
`file_not_found` and `copy_symbol` returns `invalid_argument` on `lib_id`.

Register the library with `register_symbol_library` and use its nickname, or
pass `library_path` and `symbol_name` to `get_symbol_info` or `copy_symbol`.
