### `check_schematic_page_fit` measures inverted pins (minor release)

At the default pin symbol size (25 mil) and line width (6 mil), the check now
measures the inversion circle and shortened stem of a visible `inverted` pin
unless it has a selected alternate or electrical type `no_connect`. If this
was the only gap, `fits` can change from `null` to `true` or `false`. Check
`findings` for title-block intrusions from the circle's stroke.

Keep checking `unmeasured` for other pin decorations, visible no-connect pins,
selected alternates and inverted pins with a different symbol size or line
width. The arguments and response keys are unchanged.
