### kicad-cli DRC reports schematic parity as not checked without a root schematic, in any KiCad language (patch release)

When the board's project has no root schematic beside the board
(`<board>.kicad_sch`, or a legacy `<board>.sch`), kicad-cli's parity test
compares nothing, exits 0 and writes an empty `schematic_parity` array.
Copperpour read that array as "not checked" only when kicad-cli also printed its
English message. With KiCad set to a language that translates it (German and
French do in KiCad 10.0.8), `run_drc`, `get_drc_violations`,
`validate_for_manufacturing`, `run_design_review` and the DRC that
`update_pcb_from_schematic` runs after an acknowledged apply reported zero
parity findings for a check that never ran.

Now, when kicad-cli writes its DRC report, an empty parity array with no root
schematic is "not checked" whatever language KiCad uses, and parity coverage is
reported as with an English KiCad:

- `run_drc` and `get_drc_violations` return `schematic_parity: null`, list it in
  `categories_not_reported` and fill `schematic_parity_diagnostic`.
- `validate_for_manufacturing` counts "DRC schematic parity was not checked" as
  an error in its verdict and `issues_count`; the listed `issues` are bounded by
  `limit`.
- `run_design_review` returns the `INCOMPLETE` verdict.
- `update_pcb_from_schematic` still applies the commit, and its reply has
  `isError: true`, a `partial` outcome and an `acknowledged_apply_unchecked`
  diagnostic. Without symbolic links (Windows) its DRC checks the synced board
  alone, where KiCad never finds a root schematic, so this is every acknowledged
  apply there, as it already was with an English KiCad.

`schematic_parity_diagnostic` now begins "kicad-cli did not run the schematic
parity test for …" instead of quoting kicad-cli's English message. Test whether
it is non-null rather than matching its text.

When the root schematic exists, an empty array is still read as "not checked"
only with kicad-cli's English message.
