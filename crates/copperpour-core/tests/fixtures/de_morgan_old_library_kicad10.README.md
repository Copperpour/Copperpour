# De Morgan symbol from an older library

One gate placed on a new project's sheet from a symbol library in KiCad 9's
format, saved by KiCad 10. A library of that format has no `(body_styles …)`:
KiCad infers the De Morgan body from its drawings, in files older than 20250827
only. The definition embedded in a newer sheet has to state it, or KiCad drops
the second body's drawings when it saves the sheet.

## Provenance

`de_morgan_old_library_kicad10.kicad_sch` was written by tool calls to
Copperpour's stdio server: `create_project` with that name, then
`add_schematic_component` of `old:GATE` as `U1` at (101.6, 101.6). It was then
saved beside its project file by `kicad-cli sch upgrade --force` (KiCad 10.0.8
on Linux), so it carries `(generator "eeschema")` and `(version 20260306)`.
Nothing was edited by hand, and a second save changes no byte. SHA-256 (first
16): `a3151462197991a1`.

The library `old` is `symbol_pins_kicad10.kicad_sym` with its format set back to
20241209, its `generator_version` to 9.0, and the one `(body_styles demorgan)`
line removed. KiCad added that line when it saved the library from a draft in
that format (see its README).

## What KiCad's save shows

The save set the generator, wrote the placed symbol's defaults (`body_style`,
`show_name`, `do_not_autoplace`) and gave its pins UUIDs. It kept the embedded
`old:GATE` byte for byte as Copperpour wrote it, `(body_styles demorgan)` and
both bodies (`GATE_1_1`, `GATE_1_2`) included.

Without `(body_styles demorgan)` in the embedded definition, the same save drops
`GATE_1_2` from a sheet of format 20260306. In a sheet of format 20250610 or
20250114 it keeps `GATE_1_2` and adds the declaration.
