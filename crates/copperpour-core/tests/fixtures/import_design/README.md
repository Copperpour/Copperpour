# Eagle files for `import_design`

A two-resistor divider in Eagle's XML format, written for this project
as input for KiCad's importers. It holds no part of anyone else's design or
library. The test `import_design_imports_an_eagle_project` in
`crates/copperpour/tests/e2e_kicad.rs` imports both files with the installed KiCad.

| File | SHA-256 | What it covers |
|---|---|---|
| `divider.brd` | `484f50c95c9c636e7ab314aa22347fd82551f57854d44735577107e7135148d3` | Two footprints, one track, and a text on the layer `Assembly_notes`, for which KiCad has no layer |
| `divider.sch` | `493f3b7700f3ec56efed616835c121e1e9eb01ff06b648b5c53cfb89df8f94ba` | Two sheets, joined by the net `MID` |

Imported with `kicad-cli` 11.0.0-rc1 and, for the board, 10.0.8:

- KiCad 11's `sch import` writes both sheets but no project file, and says that
  only the first sheet can be reached. `import` writes a project that lists both.
- KiCad 11 reports `Assembly_notes` as `UNDEFINED` and leaves its text out.
  KiCad 10 keeps the text on a layer named `UNDEFINED` and reports only the
  new board's layers; `kicad-cli` then refuses to load that board until the
  item is resolved in the PCB Editor and saved.
