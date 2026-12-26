### Live queries list KiCad 11 ellipses, and `transform_pcb_items` refuses them (patch release)

Copperpour's KiCad 10 protocol cannot read the geometry of an ellipse or elliptical arc on
a board open in KiCad 11 ([#1900](https://github.com/Copperpour/Copperpour/issues/1900)).

- `query_pcb_items` failed with `handler_error` wherever on the board the ellipse was,
  unless `kinds` or another filter left it out. It now lists the ellipse in `graphics`
  with `shape: null` and no points, and the other items as before. The ellipse is held
  against the region by KiCad's box of it, so with `match: "intersecting"` a region in a
  corner of that box, or inside an unfilled ellipse, lists it too. `geometry: true` adds
  the box.
- `transform_pcb_items` answered ok with `unchanged: true` and left the ellipse in place.
  It now answers `plan_blocked` in the dry run already, and so does a selection or a group
  that holds one. Leave the ellipse out of the selection, or make the move in KiCad.

Boards without such graphics are not affected.
