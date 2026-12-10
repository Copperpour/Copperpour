### Live footprint updates keep an untouched polygon's repeated closing point (patch release)

A live update that sends a whole footprint back to KiCad, such as `move_component`,
`rotate_component`, `transform_pcb_items` or `set_placed_footprint_models`, dropped the
repeated closing point of a footprint polygon the call never touched (#1326). KiCad 10.0.8
sends such a polygon, loaded from the board file, closed with every point, and drops that
point when it receives it back closed. The saved board then held one point fewer than the
library, and DRC reported `lib_footprint_mismatch` for the footprint.

Every footprint sent through KiCad's `UpdateItems` now goes out with each outline or hole
whose last point repeats its first marked open, in its graphics and in its custom pads'
primitives, as placement sends them since v0.19.0. KiCad keeps the point, and a board
saved afterwards holds the same points as the library. Until the board is saved and
reopened, the PCB Editor's DRC can still report `lib_footprint_mismatch` for that
footprint; `kicad-cli pcb drc` on the saved board is not affected.
`update_pcb_from_schematic`, which already returns the
`lib_footprint_mismatch_until_reopen` diagnostic for the footprints it adds or replaces,
now also returns it for a footprint it resends as KiCad held it. Board-level polygons,
outside any footprint, are covered separately (#1362, `board-polygon-closing-point.md`).

`transform_pcb_items` reported moving such a footprint as `mutation_outcome_uncertain`,
since KiCad then held one point fewer than its plan. Its plan now holds the same open
outline, so the move is `complete`, undoing a batch after KiCad renets copper is proven
rather than uncertain, and a transform that moves nothing is still `unchanged`. A pad edit
on such a footprint through `set_pad_net` or `set_teardrop_settings` is likewise applied
rather than uncertain.
