### KiCad 10.99 boards: footprint zones, points and placements read where KiCad puts them (patch release)

From board version 20260616, KiCad 10.99 writes the outline of a zone a
footprint owns, and a footprint's `(point …)`, in the footprint's frame;
KiCad 10 wrote them in board coordinates. Three readers still read them, or
the footprint's `(at …)`, the KiCad 10 way:

- `get_board_extents` measured those points and zone outlines near the board
  origin, so the extents of a 10.99 board grew to take them in;
- `plan_zone_stitching` lost every pad of a footprint placed by
  `(transform …)`, and a footprint rule area kept vias out of the wrong place;
- `replace_board_outline` did not see the Edge.Cuts of a footprint placed by
  `(transform …)`, in a saved board or in the board text a KiCad 10.99 editor
  sends, so it refused a contour such a footprint closes as open.

They now read both versions. A footprint placement they cannot follow (a
`(transform …)` with a `(scale …)` other than `1 1`, a `(flip …)`, or a
position beyond the board's range) is no longer passed over in silence:

- `replace_board_outline` refuses with `plan_blocked`, naming the footprint
  and the reason, when such a footprint owns Edge.Cuts shapes, instead of
  checking contours without them;
- `plan_zone_stitching` counts the footprint's pads, Edge.Cuts and copper
  shapes it skips (`pad`, `board edge`, `copper shape`) and, on a KiCad 10.99
  board, the footprint rule areas (`footprint rule area`), so coverage is
  `partial`; the fills of the footprint's zones, in board coordinates, are
  still read.

KiCad 10 boards read as before. KiCad 10.99 writes a non-unit `(scale …)` for a
footprint scaled in the editor, so a scaled footprint that owns Edge.Cuts causes
`replace_board_outline` to refuse with `plan_blocked` and causes `plan_zone_stitching`
to report `partial` coverage while skipping its pads, shapes, and rule areas; reset the
footprint's scale to `1` in KiCad to clear the refusal or restore full coverage.
