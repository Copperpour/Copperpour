### New tool `set_routing_lock` (minor release)

`set_routing_lock` (`pcb_copper`) locks or unlocks existing tracks, arcs and
vias on the board open in KiCad. Select them by `uuids`, by `nets` (every
routing item on those nets) or with `all: true`, optionally narrowed by
`item_types` (`track`, `arc`, `via`), and set `locked` to true or false. Like
`set_via_positions`, it runs as a dry run by default, and applying needs that
dry run's `plan_revision` as `expected_plan_revision`. The apply is one KiCad
commit and undo step, every changed item is read back, and nothing is saved.

Items already in the requested state are counted in `already_in_state_count`
and not sent. Requested nets with no routing are listed in
`nets_without_routing`.

It refuses before any write:

| Condition | Error kind |
| --- | --- |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| The board or selection changed since the dry run | `stale_target` |
| `dry_run: false` without `expected_plan_revision` | `invalid_argument` |
| The board is not open in KiCad | `wrong_document` |

A commit KiCad refuses is dropped and reported as `plan_blocked` once the
original lock states read back. A commit whose readback does not match, or
whose drop KiCad does not confirm, is `mutation_outcome_uncertain`, with the
`uuids` to inspect before retrying.

`export_specctra_dsn` keeps locked tracks and vias as fixed routing and refuses
unlocked ones. Callers can now lock the copper to keep from Copperpour. Before
this, locking needed KiCad's GUI.
