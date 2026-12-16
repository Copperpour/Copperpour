### `create_footprint` and `edit_footprint_pad` chamfer pad corners (minor release)

Issue #107. A `create_footprint` pad and an `edit_footprint_pad` call take two optional
fields: `chamfer_ratio`, the chamfer size as a fraction of the pad's smaller side (0
through 0.5, as KiCad's `chamfer_ratio`), and `chamfered_corners`, a list of
`top_left`, `top_right`, `bottom_left` and `bottom_right` in the pad's unrotated axes.
Calls that leave both out write what they wrote before.

The pad is written as KiCad writes a chamfered pad: a `roundrect` with
`roundrect_rratio`, `chamfer_ratio` and `(chamfer …)`, the corners in KiCad's order. A
`rect` becomes a roundrect with `roundrect_rratio 0`, which is KiCad's "Chamfered
rectangle". Omit `roundrect_rratio` when specifying a `rect` with chamfers. A roundrect
keeps its rounding ratio, or gets KiCad's default 0.25 when it has none.
When editing a chamfer, pass `roundrect_rratio` to replace invalid or duplicate saved
rounding. The edit refuses before writing if it cannot keep the saved rounding.
`create_footprint` needs both fields together. `edit_footprint_pad` needs both for a pad
that is not chamfered yet, and can keep the omitted value from the saved pad if it is
valid. If KiCad saved an empty `(chamfer)` list, supply a nonempty `chamfered_corners`
list to set the ratio. The edit reports `chamfer_ratio` and `chamfered_corners` with
their previous and current values, and `shape` as written. As before, setting `shape`
without either chamfer field removes the pad's base chamfer.

A chamfer on a pad that is not `rect` or `roundrect`, or only one of the two fields on
a pad that is not chamfered yet, is refused as `invalid_argument` naming the field, and
nothing is written.

`get_footprint_info` with `include_pads` adds `chamfer_ratio` and `chamfered_corners` to
the chamfered pad itself, including on pads with no copper. These fields describe the
pad's base shape. The chamfer arguments and these readback fields do not edit or inspect
per-layer padstack overrides.
