### New tool `compare_kicad_files` (minor release)

Issue #1892. `compare_kicad_files` in `design_review` compares two saved versions of a
KiCad board (`.kicad_pcb`), schematic (`.kicad_sch`), symbol library (`.kicad_sym`), or
footprint library folder (`.pretty`) using KiCad 11's `kicad-cli pcb|sch|sym|fp diff`.
On KiCad 10 it returns `unsupported_capability`. Support is checked by hand against
KiCad 11.0.0-rc1 on Linux only.

```json
{
  "before": "rev1/board.kicad_pcb",
  "after": "rev2/board.kicad_pcb",
  "limit": 50,
  "include_image": true
}
```

The answer returns `differences_found`, `counts` and `counts_by_type` across all changes,
and up to `limit` items (`0` for counts only) with `box_mm` in mm, old and new
`properties`, and nested `items` for modified objects. For a single `.kicad_mod`, pass
its `.pretty` folder. Schematics compare the whole hierarchy from the given root, so each
version needs its child sheet files beside it; a missing or unparseable child sheet is
refused (`file_not_found` or `malformed_file`).

If a compared file (including a child sheet or a file inside a `.pretty` folder) is saved
between KiCad runs in a call with modified items or an image, the call is refused as
`conflict` with `error.paths` naming the changed files. Comparing again is safe, as
nothing was written.

For boards, `not_compared` notes what KiCad omits (net-only moves, changed pad shapes,
moved or resized items inside a footprint, and teardrops), so no differences does not
prove the boards equal. `include_image` (boards only) returns a PNG rendered from KiCad's
SVG with added items green, removed red, and modified amber. Unsaved editor changes are
not seen, and git revisions and merging are not included.
