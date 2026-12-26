### Tools lay out the schematic items they add as KiCad does (patch release)

Issue #1981. Some tools wrote the items they add in a layout of their own, mostly with
spaces, and the next save in KiCad rewrote those lines. It concerned buses, bus entries,
hierarchical sheets and text notes, the net labels of `connect_passthrough` and
`connect_pins_to_bus` and those `batch_connect_to_net` places without a stub, and the
wires and junction dots of tools that route, split, move, place or delete. They are now
written as KiCad 10 saves them, with tabs and one list to a line. So are the
`sheet_instances` and `embedded_fonts` records a root sheet gets when it has none.

Those net labels no longer carry `fields_autoplaced`, which KiCad drops when it saves. A
note says `(exclude_from_sim no)` and every new junction dot `(color 0 0 0 0)`, which
KiCad adds, and a sheet's fill ends in `0`, not `0.0`. The items, their positions and
their connections are the same. A caller that compares a schematic's text, not its items,
sees the new layout. Items already in a file keep theirs.
