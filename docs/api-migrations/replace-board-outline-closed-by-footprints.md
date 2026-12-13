### `replace_board_outline` closes a contour through footprints' Edge.Cuts (minor release)

A contour whose last end is not its first start was refused as not closing. It is now
drawn ([#1448](https://github.com/Copperpour/Copperpour/issues/1448)) when its end
meets an Edge.Cuts line or arc a footprint owns, as a card edge's does, and footprints'
Edge.Cuts lines and arcs lead on from there, end to end, to its start or to the start of
another such contour, which goes on in turn. Those lines and arcs are checked with the
contour, for size as its own are and for crossings and nesting, and left as they are. A
contour that still does not close is refused as before, now naming the nearest end of a
footprint's Edge.Cuts line or arc; one whose way on forks, stops, or meets the end of a
footprint's Edge.Cuts curve, which KiCad chains too, is refused naming the point.

Each row of `contours` in the answer lists under `references` the footprints in the loop
that closes it, and has no `references` when the contour closes by itself. `x_min` to
`y_max` take in those footprints' lines and arcs. A plan for a contour that footprints
close goes stale when any footprint's Edge.Cuts line or arc, or a curve's end, changes,
or is refused as not closing if the change leaves it open. Whether each contour closes,
and the crossing and nesting checks, now come once the board has been read, so a board
that cannot be read is reported before them.
