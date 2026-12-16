### `update_footprints_from_library` skips a footprint it can't build and refreshes the rest (minor release)

Before, a dry run or apply returned `status: "conflict"` with no changes planned when any
one selected footprint got `footprint_library_resolution_failed`,
`footprint_library_read_failed`, `unsupported_library_footprint` or `invalid_library_id`,
or owned a group (`footprint_children_not_carried`).

Now each such footprint is skipped whole and the others are planned and applied, as
KiCad's Update Footprints from Library does and as `update_pcb_from_schematic` skips
parts. The response lists the skipped footprints in `skipped_footprints` (`code`,
`message`, `reference`) and counts them in `coverage.skipped_footprint`; `status` is
`ready`, or `noop` when nothing else changes. A footprint named in `references` is skipped
the same way.

Still a whole-run conflict in `diagnostics`: a reference that is missing or duplicated, a
named footprint without a library link, a footprint whose groups can't be read from the
live board, and `footprint_update_conflict` (an update the board cannot take as built,
such as one that would drop a connected pad the library no longer has, or a library item
on a copper layer the board does not have). A footprint that owns a group is found once
the rest of the plan is ready, so it is listed among the skips only then.

A skipped footprint is part of the plan revision, so an apply whose skips differ from its
dry run's returns `stale_plan_revision`. An apply that skipped footprints reports
`outcome.status` `partial` (the skips count as failed), and one that skipped all it would
have refreshed reports `failed`, as `update_pcb_from_schematic` reports its skipped parts;
a dry run's outcome stays `complete`. An apply whose commit KiCad refuses or whose outcome is
uncertain lists the skips in `skipped_footprints` too, and counts them as requested and not
completed. Its `coverage` holds the plan's counts. A refused commit applies none and its
`coverage.conflicts` counts the refusal; in an uncertain reply `coverage.changed.applied`
counts the footprints the readback verified, as `outcome.completed` does (zero when none
did). A refusal before the board was planned (`preflight_conflict`) carries
`coverage.skipped_footprint` and an empty `skipped_footprints`. Callers that
treated `conflict` as "a footprint can't be refreshed" should read `skipped_footprints`
instead.
