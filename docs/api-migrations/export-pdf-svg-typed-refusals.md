### `export_pdf` and `export_svg` refuse bad input with specific error kinds (minor release)

Issue #1776. These expected failures of `export_pdf` and `export_svg` used to return a
reportable `handler_error`. They now return a specific `error.kind`, keep KiCad's text in
the message, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `board` does not exist | `file_not_found` |
| `board` is empty, a directory or not a valid path | `invalid_argument`, field `board` |
| `board` is malformed, or `kicad-cli` cannot load it | `malformed_file` |
| `board` cannot be read for lack of permission, or `kicad-cli` is not installed | `plan_blocked` |
| `kicad-cli` reports that it knows none of the names in `layers`, or plots nothing because the first name it knows is a copper layer the board lacks | `invalid_argument`, field `layers` |
| `output` names a directory or cannot be written, or another program holds the file | `invalid_argument`, field `output` |

A `kicad-cli` failure that none of these explain is still a `handler_error`.

`export_svg` now writes to a temporary folder beside `output` and moves the finished file
into place, as `export_pdf` already did. A failed export leaves the previous SVG unchanged,
and a run in which `kicad-cli` reports success but writes no SVG is an error.

Without `layers`, `export_pdf`, `export_svg` and `export_gerber` now also accept the board
KiCad writes for a new project, which has no `(layers)` table, and use KiCad's default
layers. `export_gerber` returns the same `board` refusals, except when only `kicad-cli`
finds the fault. `export_schematic_pdf` also returns `invalid_argument` for `output` when another
program holds the previous PDF, and for a `schematic` or `output` file name the system
does not allow. Callers that matched `handler_error` for these causes
should branch on `error.kind`.
