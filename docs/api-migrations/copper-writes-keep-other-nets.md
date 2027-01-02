### Track and via tools refuse to move copper to another net (minor release)

Issue #2154. On each commit KiCad gives connected tracks, arcs and vias one net. A new
track or via that touched copper of another net could therefore move that copper onto
its own net, or be stored on the other one, while the tool reported success. DRC then has
no short to report.

`route_trace`, `route_differential_pair`, `route_pad_to_pad`, `add_via`, `move_via` and
`plan_bga_fanout` with `apply: true` now compare the nets of the board's tracks, arcs
and vias before and after their commit. If any changed, a second commit undoes the call
and puts the other items back, and the call fails with `plan_blocked`. Each reason names
one item and both nets, and KiCad's undo history holds both commits. Copper with no net
may still take the net of the track or via it joins. Before KiCad 10.0.7, putting a via
back can reset its teardrop settings; the `plan_blocked` answer names each such via, so
set them again in KiCad. When the undoing cannot be confirmed, the answer is
`ipc_outcome_unknown`, without those names: inspect the named copper and its teardrop
settings before retrying. `add_via` and `move_via` used to undo only their own via, and
only when that via had changed net.

`route_trace` and `route_differential_pair` also test their tracks before writing. A
track that would touch a pad, via, track or arc of another net is refused with
`plan_blocked` and a `copper_check`, as `route_pad_to_pad` does. Contact with a via,
track or arc that has no net is not refused; contact of a track on a net with a pad that
has no net is refused in this release. Draw a path clear of the named copper, or remove
it first. To write anyway, use `apply_copper` with `allow_copper_conflicts: true`.
`add_via`, `move_via` and `plan_bga_fanout` with `apply: true` test their copper before
writing in the same way (issue #2210).

`repeat_layout` tests the routing it copies against the copper that stays, unless
`copy_routing` is false. A copy that would touch copper of another net is refused with
`plan_blocked`, or applied with a `warning` when `allow_copper_conflicts` is true. The
refusal carries the result as top-level `copper_check`; a live dry run or an applied
layout carries it in `routing.copper_check` when anything is copied. The closed-file path
does not run this test.
