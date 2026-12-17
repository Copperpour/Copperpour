### New toolset `sch_tables`: `add_schematic_table`, `list_schematic_tables`, `edit_schematic_table` (minor release)

Three new saved-file tools add, list and edit a sheet's tables, what KiCad 8 and later
draw with Place > Add Table
([#1046](https://github.com/Copperpour/Copperpour/issues/1046)). They are a toolset of
their own, `sch_tables`, since `sch_batch` holds 20 tools.

`add_schematic_table(schematic, x, y, column_widths, rows, row_height?, external_border?,
header_separator?, row_separators?, column_separators?, revision?)` writes a table whose
top-left corner is at `x`, `y` (millimetres, rounded to KiCad's 0.0001 mm), with one
column per entry of `column_widths` and one row of `row_height` (default 5.08 mm) per
entry of `rows`, each a list of one string per column. The four line flags default to
`true`, as a new KiCad table draws every line. Cells are a new KiCad table's cells in a
project of default settings: 1.27 mm text at their top left, 0.9525 mm margins, no
fill. The block is written as
KiCad 10 saves it, so a save in KiCad keeps its bytes, before the sheet's first placed
symbol or, on a sheet without one, before KiCad's trailing instance tables.

`list_schematic_tables(schematic)` returns `count`, `tables` and the sheet's `revision`,
with `source: "file"`. Each table has `uuid`, `x` and `y` (its first cell's corner),
`width` and `height`, `column_widths`, `row_heights`, `rows` (the cell texts row by
row, as written) and `display_rows` (the same with each KIID cross-reference shown as a
reference). As in KiCad, the symbol is the one of the path's last uuid, so KiCad 8's
bare `${<uuid>:FIELD}` is shown too, with the reference of the sheet instance the path
names, or else of the first. A merged-away cell is listed with its text, as KiCad keeps
it.

`edit_schematic_table(schematic, uuid, revision, rows)` replaces the rows of the table
`uuid` on a sheet that still has `revision`. The table keeps its uuid, position, column
widths, border and separators. Row `i` keeps the height and the cells of the table's
row `i`: each cell's uuid and every token but its text, position and size, laid out as
KiCad lays it out. Rows past the old last row take the last row's height and cell style
under new uuids; rows past the new last row are removed.

In both writes, a cross-reference `${REF:FIELD}` whose `REF` is the reference
eeschema shows for a placed symbol of the design (with its unit in the project's unit
notation when the symbol has several units) is stored in KIID form,
`${/<sheet path>/<symbol uuid>:FIELD}`, as KiCad's table dialog stores it, so it keeps
naming that symbol when the design is renumbered. Every top-level sheet of the project
is searched, and the first such symbol in hierarchy order is taken. A reference that
names no symbol, an escaped `\${…}` or `\@{…}` expression and a text variable stay as
typed. Line breaks are written as `\n`, carriage returns dropped.

#### Refusals and recovery

- `invalid_argument`: a missing, malformed or non-positive length, a `rows` entry that
  is not one string per column (`rows[i]`), a non-boolean line flag, a directory given
  as `schematic`, or an edit `uuid` that names an item other than a table. Nothing is
  written.
- `file_not_found`: the sheet, or a sheet file of its hierarchy, does not exist,
  or access to the target sheet was denied. Check the message before retrying.
- `malformed_file`: the sheet or a sheet of its hierarchy is not UTF-8, cannot be parsed
  or walked, or holds a table without cells, a cell without its text, position, size or
  uuid, or column widths and row heights that do not match its cells.
- `stale_target`: a `revision` the sheet no longer has, a `uuid` that names no item of
  the sheet, or a prepared sheet that changes anything but the table. Nothing is written;
  list again and pass the new `revision` (and `uuid`).
- `plan_blocked`: `edit_schematic_table` on a table with a merged or rotated cell.
  Edit that table in KiCad.
- `conflict`: KiCad holds the sheet or its project's root schematic open, the sheet
  changed after it was read, or its project cannot be told.
- `mutation_outcome_uncertain`: the file read back is not the text written. Reload and
  inspect before retrying.
