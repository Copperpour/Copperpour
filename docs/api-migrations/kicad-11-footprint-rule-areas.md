### Footprint rule areas stay in place on KiCad 11 (patch release)

KiCad 11 sends and takes the outline of a zone a footprint owns in the
footprint's frame. Copperpour treated it as board coordinates, as KiCad 10 has
it, and reported success while the rule area landed elsewhere. On KiCad 11 and
its 10.99 development builds:

- `move_component`, `rotate_component`, `set_component_placements`,
  `align_components`, `repeat_layout` and `transform_pcb_items` leave a
  footprint's rule areas where they are on the footprint.
- `update_footprints_from_library`, `place_component`,
  `place_component_array`, `duplicate_component` and
  `update_pcb_from_schematic` write them in the footprint's frame.
  `update_footprints_from_library` no longer plans `rule_areas` for every
  footprint that has one.
- `plan_zone_stitching` and `plan_edge_stitching` read them where they are on
  the live board.

Arguments, response fields and results on KiCad 10 do not change. For a
footprint that owns a zone, these tools now ask KiCad its version before they
send that footprint; if KiCad does not answer, the call fails.

A board changed this way by an earlier release still has the misplaced rule
areas. Run `update_footprints_from_library` on its footprints to put the
library's rule areas back.
