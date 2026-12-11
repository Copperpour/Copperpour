### `compare_schematic_layout` blocks a cut in the bus between sheet pins (patch release)

When it compares a sheet against a baseline, `compare_schematic_layout` now
also compares which bus-named hierarchical sheet pins and bus labels (names
such as `D[0..1]`) the sheet's drawn buses join, through bus segments,
junctions and same-named bus labels. A candidate in which two of them are no
longer joined, or newly joined, returns `blocked` with a reason such as `the
bus of [sheet … pin D[0..1], sheet … pin D[0..1]] would lose [sheet … pin
D[0..1]]`. Before, only wires were compared, so none of these were blocked: a
bus cut between two sheet pins, or between a hierarchical label and a sheet
pin, could return `unchanged`. For an edit to be accepted, keep the bus
continuous or join its pieces with same-named bus labels.

The check follows drawn bus geometry, not bus members. KiCad can still join
a cut bus by member name, for example through a sheet pin's own name or a bus
entry to a same-named net on the sheet, so such an edit may be blocked
although KiCad keeps the net. A sheet pin that a bus passes through without
ending on it is not treated as joined to that bus unless a junction marks it.

`plan_schematic_cleanup`, `apply_schematic_cleanup`,
`autoplace_schematic_fields`, and the `autoplace_fields` option of
`add_schematic_component`, `batch_place_components` and
`rotate_schematic_component` check their candidates with the same comparison.
The score terms, arguments and response fields are unchanged.
