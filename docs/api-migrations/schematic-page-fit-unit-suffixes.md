### Page-fit checks measure custom multi-unit reference suffixes (minor release)

`check_schematic_page_fit` and `preview_block_order` now format multi-unit symbol
`Reference` fields using the owning project's `schematic.subpart_id_separator` and
`schematic.subpart_first_id` settings and the embedded library symbol's `(unit_name ...)`
records, matching KiCad 10.0.9 SVG exports. Previously, non-default project notation or
any `(unit_name ...)` record reported `symbol_unit_suffix_not_measured`, leaving `fits`
at `null` in `check_schematic_page_fit` unless another finding already made it `false`.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for frame overflows and title-block intrusions caused by longer separators
or custom unit names (for example, `U1.Secondary` instead of `U1B`). Finite floating-point
project settings truncate toward zero, out-of-range or non-numeric values fall back to
KiCad's defaults, the last `(unit_name ...)` record across matching unit sub-symbols
wins, an empty `""` clears back to the project notation, and single-unit symbols ignore
`(unit_name ...)`.

These refusals remain in `unmeasured` (or stop `preview_block_order`):

- `symbol_unit_suffix_not_measured` for a `(unit_name ...)` placed on the parent symbol
  instead of a unit sub-symbol, or one with no value, an unquoted value or extra tokens.
  Re-embed the symbol from its library with `update_symbols_from_library`, or restore the
  schematic from a good copy. KiCad 10.0.9 cannot load a schematic with any of these
  except an unquoted value, where a resave is enough: it quotes a word and drops a number.
- `unsupported_glyph` for control-character separators or unit codes outside the stroke
  font (such as `subpart_first_id: 122` at unit 26). Change the project setting or unit
  name to printable characters.
- `unsupported_multiline_text` for a `(unit_name ...)` containing a newline, and
  `unresolved_text_variable` for one containing `${...}` or `@{...}`. Use a single-line
  literal unit name.
- `project_overbar_offset_not_measured` when the suffix produces an overbar (including
  `subpart_id_separator: 126` combined with `{...}` in `(unit_name ...)`) and the
  project's `overbar_offset_ratio` is not `1.23`.
- `project_text_pen_not_measured` when the project's `default_line_thickness` (rounded to
  1/254 mil, with values outside `5` to `1000` mil reset to `6`) is not `6` mil.

Arguments and response keys are unchanged. Sibling tools (`check_schematic_overlaps`,
`check_placement`, `compare_schematic_layout`, `autoplace_schematic_fields` and
`apply_schematic_template`) are unchanged in this release. Behavior was verified against
KiCad 10.0.9 SVG exports; other KiCad versions were not observed.
