### Closed-file moves and placements keep a footprint's rule areas and points with it (patch release)

A KiCad 10 board file holds the outline of a zone a footprint owns, and a
footprint's reference points (`(point …)`), in board coordinates. When no KiCad
had the board open, Copperpour changed the footprint's placement, left them
where they were and reported success. Now, on a board that is not open in KiCad:

- `move_component`, `rotate_component`, `set_component_placements`,
  `repeat_layout`, `place_decoupling_caps` and
  `refine_placement_force_directed` move and turn them with the footprint, and
  a zone's fill too.
- `place_component` puts them at the placed footprint. They were written at the
  library's own coordinates, near the board's origin.

On a board saved by KiCad 11 or its 10.99 development builds (file version
20260616 or later) the outlines and points are relative to the footprint and
stay as they are.

A move, turn or placement that would have to change a zone's or point's
coordinate it cannot read as a number is now refused, and the board is not
changed. Arguments and response fields do not change.

A reference point is still not mirrored to the other side when `flip_component`
flips the footprint in a closed board, or `place_component` places it on `B.Cu`
(#1763).

A board changed this way by an earlier release still has the misplaced items.
Open it in KiCad and run `update_footprints_from_library` on its footprints to
put the library's rule areas and points back.
