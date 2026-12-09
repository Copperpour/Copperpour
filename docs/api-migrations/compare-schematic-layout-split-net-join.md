### `compare_schematic_layout` names a join between parts of split nets (patch release)

The layout comparison read each baseline net through its first pin. When nets
split and parts without their net's first pin joined, it reported the losses
but not the new connection. It now checks every part of each baseline net and
reports a gain for each part that takes pins from another net. A gain line
lists only the pins of the part that gains, for example
`the net of [R2 pin 1] would gain [R5 pin 1]`, so a gain reported for a part
of a split net names fewer pins than before. A net that gains pins without
splitting is reported as before. Loss and rename lines are unchanged.

The verdict was already `blocked` and does not change. `move_region` with
`include: "all"`, `plan_schematic_cleanup`, `apply_schematic_cleanup` and
`preview_block_placement` share this comparison, so their net-change reasons
and blockers can gain these lines or name fewer pins in a gain line. Which
moves, cleanups and placements they refuse does not change. Arguments and
response fields are unchanged.
