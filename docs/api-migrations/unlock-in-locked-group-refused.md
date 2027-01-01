### Unlocking an item in a locked group is refused (minor release)

With `locked: false`, `set_routing_lock`, `edit_board_text` and `edit_component`
now return `plan_blocked` for an item in a locked group, directly or through a
group inside it, and write nothing. `set_routing_lock` refuses in the dry run
too, and refuses the whole request if any selected item is in such a group.

KiCad keeps every item of a locked group locked. On KiCad 10 these calls
reported success while the group stayed locked, and on KiCad 11 they returned
`mutation_outcome_uncertain`. The refusal names the group: unlock it in KiCad,
then call the tool again.

KiCad before 10.0.7 does not report whether a group is locked, so there the
unlock is refused for an item in any group, and the refusal says so. Update to
KiCad 10.0.7 or newer, or unlock the item in KiCad. If the groups cannot be read,
the call fails and nothing is written.
