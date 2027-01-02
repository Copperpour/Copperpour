### `add_via`, `move_via` and `plan_bga_fanout` check before writing (minor release)

Issue #2210. Before this change, `add_via`, `move_via` and `plan_bga_fanout` with
`apply: true` wrote first and compared nets after the commit. That missed two shorts
that left a `shorting_items` DRC error while reporting success: copper on a net touching
a pad with no net, and copper touching a pad of its own net and also a pad of another
net (for example, a through via on a pad of its net on `F.Cu` with a pad of another net
below it on `B.Cu`). Other contact with another net was undone only after writing.

All three now test the planned copper against the live board before writing and return
`plan_blocked` with `copper_check` when a via or stub would touch a pad, via, track or
arc of another net, or when copper on a net would touch a pad with no net. Nothing is
written. `plan_bga_fanout` with `apply: true` refuses the whole fanout if any stub or
via conflicts; without `apply`, it still returns the plan without testing.

None of the three has an override. Keep clear of the conflicting copper or remove it
first. For a pad with no net, give the pad the new copper's net first with `set_pad_net`,
or write the copper with `apply_copper` and `allow_copper_conflicts: true` (which leaves
the short until the pad has that net).

Still allowed: contact with a via, track or arc that has no net, and copper with no net
on a pad with no net. The net comparison and undo after the commit stay in place as the
second guard.
