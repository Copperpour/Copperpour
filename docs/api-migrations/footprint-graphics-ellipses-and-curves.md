### Footprint graphics tools read ellipses and curves (minor release)

Issue #1948. `get_footprint_info` with `include_graphics` left KiCad 11's ellipses and
elliptical arcs (`fp_ellipse`, `fp_ellipse_arc`) and Bézier curves (`fp_curve`) out of
`graphics`, and `set_footprint_graphics` kept them on a layer it reported as replaced or
cleared. Neither said so. Now:

- `get_footprint_info` lists them, and `graphic_count` counts them. Their own keys are:
  - `ellipse`: `center`, `major_radius_mm`, `minor_radius_mm`, `rotation_degrees` (the
    major axis' angle from +x towards +y) and `fill`.
  - `ellipse_arc`: the same without `fill`, and `start_angle_degrees` and
    `end_angle_degrees`. As in KiCad's file, these two are angles of the ellipse's
    parameter, not directions from its center.
  - `curve`: `points`, which are its start, two control points and end.
- `fill` can also be `hatch`, `reverse_hatch` or `cross_hatch`. A hatched rectangle,
  circle or polygon used to refuse the whole listing. `graphics` items still take only
  `none` and `solid`, so replacing a hatched shape drops its hatch.
- `set_footprint_graphics` selects ellipses, elliptical arcs and curves by `layer` and by
  `item_id`, and `matched_count` counts them. A `replace` or `delete` by `layer` now
  removes them. As for the others, it is refused when one is in a group, and replacing one
  that opens the solder mask needs `solder_mask` on each new shape.

No `graphics` item writes an ellipse or a curve. To keep one while changing the rest of
its layer, replace or delete the layer's other graphics by `item_id`, which needs them to
have an ID.
