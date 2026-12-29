### `apply_copper` takes copper off in the commit that creates it (minor release)

Issue #1972. `apply_copper` takes `remove`, the UUIDs of tracks, arcs and vias to take off
the board in the commit that creates the new items, so one undo step brings the old copper
back and takes the new off. A plan may consist of removals alone. A UUID that is empty or
repeated, that the board does not have as a track, arc or via, or whose item is locked or
of unknown lock state is `invalid_argument`.

Every successful answer now also has `removed_count` and `removed`, empty when the plan
removes nothing: each item as KiCad held it, with its `kind`. The apply of a
`plan_routed_board_import` plan has only the count, 0. The copper check and the DRC of a
dry run with `drc` leave the removed items out, and `drc.open_nets` covers their nets too.
The `plan_revision` covers KiCad's message of each, so one that moved or changed net since
the dry run makes the plan `stale_target`; one deleted or locked since is
`invalid_argument`. The items are read again inside the commit, and a change found there
is `stale_target` once the commit is dropped, with nothing written.

When KiCad stores a new item on another net, the second commit that removes the batch
puts the removed items back, outside any group they were in, and `plan_blocked` says so.
KiCad's message of an item does not carry every setting (before 10.0.7: a track's or
arc's solder mask, a via's free flag and teardrops), so an item put back must also read
in KiCad's board text as before. If that cannot be confirmed, or the outcome of a commit
that was to remove items is unknown, `mutation_outcome_uncertain` names their UUIDs too;
undoing this call's steps in KiCad brings such items back.

An apply takes the plan of a kept dry run only when it omits `remove` too.
