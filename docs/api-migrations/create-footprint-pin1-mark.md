### `create_footprint` takes `pin1_mark` to leave out the pin-1 marks (minor release)

Issue #1189. `create_footprint` takes an optional boolean `pin1_mark`, default `true`.
Calls that omit it, or pass `true`, write what they wrote before. For a footprint with
pads, that is a fabrication outline with its corner nearest pin 1 cut and, when
`silkscreen` is `outline` or `pin1_only` and a position clears the pads, a pin-1 dot on
the silkscreen.

With `pin1_mark: false`, for parts without polarity such as resistors and capacitors,
no dot is drawn and the fabrication outline (F.Fab, or B.Fab for back-only copper) is a
plain `fp_rect`, as in KiCad's stock `C_0805_2012Metric`. The silkscreen outline follows
`silkscreen` as before, and the result reports `pin1_marked: false`.

`pin1_mark: false` with `silkscreen: pin1_only` is refused as `invalid_argument` on
`pin1_mark` before anything is written. Use `silkscreen: none` for no silkscreen
graphics.
