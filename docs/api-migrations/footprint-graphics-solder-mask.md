### Footprint graphics: copper with solder mask is read, selected and written (minor release)

KiCad writes a copper graphic whose "Solder mask" is on as `(layers "F.Cu" "F.Mask")` (or
`B.Cu` / `B.Mask`), with `(solder_mask_margin …)` for a local margin. Before,
`get_footprint_info` with `include_graphics` refused the whole footprint ("graphic layer
is missing"), `set_footprint_graphics` refused such a graphic by `item_id`, a `layer:
"F.Cu"` selector skipped it while reporting success, and no new shape could open the mask.

Now:

- `get_footprint_info` lists it on its copper layer with `solder_mask: true`, plus
  `solder_mask_margin_mm` when the graphic sets its own margin. Other graphics have
  neither key.
- `set_footprint_graphics`: `selector.layer: "F.Cu"` and `selector.item_id` find it, and
  `delete` removes it. An `F.Mask` selector does not select it.
- A shape (not a text) on `F.Cu` or `B.Cu` takes `solder_mask` (default `false`) and, with
  `solder_mask: true`, `solder_mask_margin_mm`: a length, rounded to the nanometre and within
  the about 2147 mm KiCad keeps, or `inherited` for no margin of the shape's own. They are
  written as KiCad writes them: `(layers "F.Cu" "F.Mask")`, then `(solder_mask_margin …)`.
  On any other layer `solder_mask: true` is `invalid_argument`; so is a margin without
  `solder_mask: true`, a margin out of range, and either key on a text.
- A `replace` that selects copper whose mask is open takes shapes only (a text takes
  no `solder_mask`), each with `solder_mask`: `true` keeps an opening over it, `false`
  closes it. Without it the call is `invalid_argument` and nothing is written. When that
  copper has its own margin, each replacement with `solder_mask: true` also needs
  `solder_mask_margin_mm` (the same value keeps it, `inherited` drops it), or the call is
  `invalid_argument`. Replacing other copper needs neither key.
- `get_footprint_info` lists a graphic's own margin as KiCad reads it: rounded to the
  nanometre and clamped to about ±2147 mm. A margin that is not a number is refused, by
  the inspection and by a selector that reaches the graphic.
- Any other layer list, such as `(layers "F.Cu" "B.Mask")`, is refused by name, and so is
  a graphic with both `(layer …)` and `(layers …)`. KiCad never writes either. Such a
  graphic refuses the inspection, and every `set_footprint_graphics` call on its footprint,
  whatever the selector, until it is fixed in KiCad (open and save the footprint).
- The masked syntax is written whatever the footprint's `(version …)`. KiCad 10 reads it in
  any version; KiCad releases older than the 20241010 format refuse it.
- A footprint with `solder_mask` copper cannot be put on a board yet: `place_component`,
  `update_footprints_from_library` and `flip_component` on a closed board still refuse it.
  Reading and writing that copper on the board is part 2 of #1187.
