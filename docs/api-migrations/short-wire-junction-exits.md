### Junction dots count short wire arms (patch release)

Junction reconciliation now counts wire arms shorter than the placement tolerance when
their endpoints meet at the saved junction point. For example, deleting a branch with
`batch_delete`, `batch_delete_schematic_wire`, or `delete_schematic_wire` keeps the dot
when one of the three surviving exits is a 0.005 mm wire. A nearby but disconnected
short wire does not keep the dot. Tool arguments and response formats are unchanged.
Wire insertion, wire splitting, power wiring, and pin or cleanup edits that
reconcile junctions use the same rule.
