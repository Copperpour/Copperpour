# `royalblue.zones.ipc.bin`

KiCad 10.0.8's `GetItemsResponse` (the file is its `Any.value`) for the two zones of
`royalblue.kicad_pcb` whose outline holds arcs (`(polygon (pts (arc ...)))`, lines 56663
and 57796 of the board): `GetItemsById` with the two KIIDs below, 11937 bytes. They are
the only zones with an arc in their outline in any `.kicad_pcb` fixture of this
repository.

Made with KiCad 10.0.8 (`kicad-cli version` printed `10.0.8` in the same run), `pcbnew`
under Xvfb with the API enabled, holding an unmodified copy of `royalblue.kicad_pcb` (not
refilled, not saved). The response's serialized bytes are written unchanged. The `parent`
of both zones is `e0efdbb9-a41f-4fe6-a374-6c2541267a35`, the board's own KIID for that
session.

| UUID | `type` | Layer | Net | Outline | Box, mm |
|---|---|---|---|---|---|
| `5735a8ec-4c09-4701-8363-571f8dfc4353` | 1 `ZT_COPPER` | B.Cu | VSYS | one polygon, 8 arc nodes, radius 0.25 mm | (146.88, 99.16), 3.3 by 9.9 |
| `3fbf99d0-27e9-4110-a352-2139dde74d30` | 1 `ZT_COPPER` | In2.Cu | +BATT | one polygon, 7 arc nodes, radius 1 mm | (137.36, 93.73), 13.1 by 9.4 |

The radii are the board's: the circle through each `(arc (start) (mid) (end))` of the
two polygons. `5735a8ec` has eight quarter circles that round the corners of an
eight-sided outline with a notch: six corners are convex and two are concave, the arc
starting at (149.28, 105.91), whose centre (149.03, 105.91) lies in the notch, and the
one ending at (149.28, 103.11). `3fbf99d0` has seven arcs of 1 mm radius: five quarter
circles and two of 45 degrees. KiCad sends the straight edges between the arcs as no
node. Both zones are filled, unlocked and unnamed. The board is Lords Boards' demo board
under the licence in `LICENSE`.
