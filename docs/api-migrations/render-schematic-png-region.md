### `render_schematic_png` can draw one region of a sheet (minor release)

Issue #1815. The new optional `region`, `{x_min, y_min, x_max, y_max}` in the sheet's
millimetres, draws that rectangle at `width_px` in place of the whole sheet, so its small
text can be read. The part of a region that is off the sheet is left out, and the region
grows to hold whole any text at least half inside it, as text the edge cuts would read as
a shorter word. Other text is still cut at the edge. The response's `region` is the
rectangle drawn.

A region under 1 mm wide or tall, one that is entirely off the sheet, and one that would
be over 8192 px tall at `width_px` are `invalid_argument`, and no PNG is written. Without
`region`, nothing changes.
