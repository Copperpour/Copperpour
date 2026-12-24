### `check_schematic_page_fit` measures the X over DNP symbols (minor release)

The check now measures the X that KiCad draws over a symbol marked do-not-populate.
Previously every such symbol was reported as `dnp_marker_not_measured`, so one
unpopulated part left `fits` at `null` for a sheet with no known conflict.

If this was the only gap, `fits` changes from `null` to `true` or `false`. Check
`findings` for overflows and title-block intrusions from the X, which can reach past
the symbol's body.

Keep checking `unmeasured`: `dnp_marker_not_measured` remains for hierarchical sheets
marked do-not-populate, and for symbols with a visible decorated pin, with text or a
Bézier curve in the body, or whose unit differs between placements of the sheet. The
arguments and response keys are unchanged.
