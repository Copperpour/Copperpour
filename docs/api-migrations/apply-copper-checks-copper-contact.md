### `apply_copper` refuses copper that would touch another net (minor release)

Issue #1699. The `apply_copper` dry run and apply now test every planned track and via
against the copper on the live board, with the outline test of the placement tools' copper
check: a track or via that would touch a pad (KiCad's own outline), via, track or arc of
another net is a conflict. The dry run still succeeds and lists the conflicts in a new
`copper_check` object (`status`, `conflict_count`, `conflicts`, `coverage`), which the
conflict refusal and the applied answer carry too.

An apply with any conflict is now refused as `plan_blocked` before anything is sent to
KiCad, with one reason per conflict. Pass `allow_copper_conflicts: true` to apply anyway,
for a caller that removes that copper next; the answer then carries a `warning`. An item
KiCad stores on another net still removes the whole batch, as before. A check that cannot
complete is `plan_blocked` on the dry run and the apply, whatever `allow_copper_conflicts`
says; a busy or not-ready KiCad keeps its retry guidance.

Only contact with those is tested, not clearance, holes, zones, copper graphic shapes or
text, or rule areas, and the items of one batch are not tested against each other:
`run_drc` checks those after a save. Before this
change such a batch was committed, and removed and refused only when KiCad stored an item
on the other net.
