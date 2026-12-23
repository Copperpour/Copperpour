### Silkscreen text thickness settings follow KiCad 11's names (patch release)

KiCad 11 renamed `min_text_thickness` to `min_silk_line_width`, the `text_thickness` DRC
check to `line_width` (extending both to silkscreen graphics), and the `.kicad_dru`
`text_thickness` constraint to `line_width` while still reading `text_thickness`. Before
this change, `get_design_rules` returned `null` for `min_text_thickness` in a KiCad 11
project, and `set_design_rules` and `set_drc_severity` reported success while KiCad 11's
DRC ignored the value. Any value set that way on a KiCad 11 project must be set again.
KiCad 10 projects keep their keys.

- `get_design_rules` and `set_design_rules`: `min_text_thickness` reads and writes
  `min_silk_line_width` when `board.design_settings.meta.version` >= 4 (`changed` reports
  `min_silk_line_width = ...`). Setting it in a section without `meta` records
  `meta.version` 2 (listed as `meta.version = 2`) even if the value is already there, so
  KiCad 11 migrates it; a repeat writes nothing. Keep passing `min_text_thickness`.
- `set_drc_severity`: accepts `text_thickness` or `line_width` (even when a KiCad 11 file
  does not list `line_width`), writing the key the project's schema reads (`line_width`
  for version >= 4, `text_thickness` otherwise). In a section without `meta`, writing
  `text_thickness` records `meta.version` 2 (`changed: true`) even if the severity is
  already there; a repeat writes nothing. Naming both in one call is refused with
  `invalid_argument`. A reply entry adds `key` only when it differs from the name passed.
- `set_custom_rule`, `list_custom_rules`, `delete_custom_rule`, `set_layer_constraints`,
  and Specctra export/routing: `set_custom_rule` accepts `line_width` and writes
  `text_thickness`, which KiCad 10 and 11 both read. A `.kicad_dru` containing
  `line_width` is no longer a parser fault.
- `run_drc`: `rules` still filters by exact name; pass `line_width` on KiCad 11.
