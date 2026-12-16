### `add_wire` and `batch_add_wire` report wire UUIDs and the junctions they add (minor release)

Issue #920. Both responses gain keys; existing keys keep their meaning.

`add_wire`'s `added_wire` now carries the new wire's `uuid` beside `x1`, `y1`, `x2`
and `y2`. A new `junctions_added` lists the junction dots the call wrote, as
`[{x, y}]` in millimetres, the form `add_power_symbol` uses. A dot that was already on
the sheet at that point is not listed.

`batch_add_wire` keeps `added_wires`, the count. A new `wires` lists each added wire
with its `uuid` and endpoints, in input order, and a new `junctions_added` lists the
dots the call wrote, as in `add_wire`.

Callers that read the sheet back to find a new wire's UUID, for
`delete_schematic_wire`, or to learn whether a dot went in, can use these keys
instead.
