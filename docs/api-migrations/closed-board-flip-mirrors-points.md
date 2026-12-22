### Closed-file flips mirror a footprint's reference points (patch release)

When no KiCad had the board open, `flip_component` turned a footprint over but
left its reference points (`(point …)`) as they were, and reported success.
`place_component` with `layer: "B.Cu"` did the same. Both now mirror a point
about the footprint's position, as KiCad does. On a KiCad 10 board the point
also moves to the other side's layer. On a board saved by KiCad 11 or its 10.99
development builds (file version 20260616 or later) it keeps its layer, as in
KiCad's development source.

A footprint with a point whose position cannot be read as numbers or, on a
KiCad 10 board, whose layer has no counterpart on the other side, is now
refused, and the board is not changed. Arguments and response fields do not
change.

A footprint flipped or placed on the back by an earlier release still has the
wrong points. Open the board in KiCad and run `update_footprints_from_library`
on it to put them right.
