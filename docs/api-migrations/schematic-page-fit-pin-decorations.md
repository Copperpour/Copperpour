### `check_schematic_page_fit` measures every pin graphic style (minor release)

At the default pin symbol size (25 mil) and line width (6 mil), the check now
measures the `clock`, `inverted_clock`, `input_low`, `clock_low`, `output_low`,
`edge_clock_high` and `non_logic` pin styles, and the X that KiCad draws at the
tip of a visible pin of electrical type `no_connect`. Previously only `inverted`
was measured and the rest were reported as `pin_decoration_not_measured`.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for overflows and title-block intrusions from these strokes.

Keep checking `unmeasured`: `pin_decoration_not_measured` remains for decorated or
no-connect pins with a different pin symbol size or line width, and selected
alternates are still reported as `pin_alternate_not_measured`. The arguments and
response keys are unchanged.
