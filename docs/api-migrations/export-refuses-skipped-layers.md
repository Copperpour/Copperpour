### Exports refuse unknown layers and layers the board does not have (minor release)

Issue #1831. `export_pdf`, `export_svg`, `export_gerber` and `export_dxf` now refuse the
whole call when `layers` contains a name KiCad does not know, or a layer the board does not
have. The refusal is `invalid_argument` on `layers`, names every such layer, lists the
board's layer table, and nothing is written.

| `layers` on a two-layer board | Before | Now |
|---|---|---|
| `["F.Cu", "F.Silk"]` (mistyped) or `["F.Cu", "In20.Cu"]` with `export_pdf`, `export_svg` | success; the file had only `F.Cu`, the response listed both | `invalid_argument` |
| the same with `export_gerber` | `handler_error` | `invalid_argument` |
| the same with `export_dxf` | success; `files` had only the `F.Cu` file | `invalid_argument` |
| `["F.Cu", "User.9"]`, a layer the board does not enable, with `export_pdf`, `export_svg`, `export_dxf` | success; plotted | `invalid_argument` |

A caller that passes one fixed layer list for every board has to leave out the layers a
board does not have. The refusal's message lists the ones in its layer table. Omitting
`layers` still selects from the board's own layers, except in `export_dxf`, which requires
the argument and now also refuses an empty list.

The check accepts every kind of name `kicad-cli` does: canonical names, the board's own
names, the names KiCad shows (`F.Silkscreen`) and groups such as `*.Cu`. A group needs at
least one of its layers on the board.

With `layers` given, a board Copperpour cannot read is now `malformed_file` in all four
tools before `kicad-cli` runs. `export_dxf` also returns the typed `board` refusals the
others have, except when only `kicad-cli` finds the fault, and a `handler_error` when
`kicad-cli` writes no file for layers the board has.

Boards from before KiCad 6 mark a hidden layer with a bare `hide`. Tools that return a
layer's `user_name` no longer report that flag as its name.
