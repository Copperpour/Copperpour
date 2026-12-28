### `apply_copper` creates arcs, and `delete_routing` gives them back (minor release)

Issue #1971. `apply_copper` takes `arcs` beside `tracks` and `vias`: each has the fields
of a track and `mid`, the point it bends through. They are created in the same commit,
checked against the copper on the board along their curve, and read back as tracks are. An
arc whose three points lie in line once rounded to the nanometre is refused
(`invalid_argument`).

An `apply_copper` answer that counts tracks and vias also has `arc_count`, and one that
lists them has `arcs`, empty when the plan has none. An apply takes the plan of a kept dry
run, or of `plan_routed_board_import`, only when it omits `arcs` too.

`delete_routing`'s `restore_plan` has `arcs`, so a deleted arc can be put back. Its
`not_restorable` lists an arc only when it is on no net or its points lie in line.

The copper checks and `query_pcb_items` took an arc whose `mid` lies within 100 nm of the
line through its ends for a straight one. They now follow its curve, also with `mid` near
or past an end. An arc that goes the long way round a circle of over 1.07 m radius is held
as the two lines through its `mid`, as KiCad tests it.
