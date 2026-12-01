### `unregister_symbol_library` and `unregister_footprint_library` remove library table entries (minor release)

Two new tools in the `library_maintenance` toolset complete the registrars in
`library`: an entry created by `register_symbol_library` /
`register_footprint_library` can now be retired through a tool instead of
hand-editing `sym-lib-table` / `fp-lib-table`. They live in
`library_maintenance` because the `library` toolset is at its 20-tool soft
cap; load it with `load_toolset('library_maintenance')`.

Both take `nickname`, `scope` (`global` or `project`, default `project`) and
`project` (a `.kicad_pro` path or project directory; required for project
scope). They report `state` of `removed` or `unchanged` — `unchanged` when the
nickname is absent or the table does not exist, with no entry change in either
case. One exception: a table whose root element is the wrong kind is repaired
on touch (as the registrars do), which writes the repaired root while still
reporting `state: "unchanged"` alongside `repaired_table_root: true`.

A removal refuses with `plan_blocked`, writing nothing, while an entry would
actually be removed and the given project's saved schematic (`.kicad_sch`) or
board (`.kicad_pcb`) still references the nickname, naming the file and the
affected lib ids in `error.reasons`. Project scope always runs the check;
global scope runs it when `project` is passed too. An absent nickname reports
`unchanged` even where the project still names it — the caller can retire a
nickname whose placements are already gone. Malformed tables and duplicate
nicknames refuse with `invalid_argument` on `table` / `nickname`, the same
kinds the registrars return. Unrelated entries, their metadata and KiCad's own
formatting are preserved.
