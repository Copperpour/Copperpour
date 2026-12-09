### New tool `set_routing_lock` (minor release)

`set_routing_lock` (`pcb_copper`) locks or unlocks existing tracks, arcs and
vias on the board open in KiCad. Select them by `uuids`, by `nets` (every
routing item on those nets) or with `all: true`, optionally narrowed by
`item_types` (`track`, `arc`, `via`), and set `locked` to true or false. Like
`set_via_positions`, it runs as a dry run by default, and applying needs that
dry run's `plan_revision` as `expected_plan_revision`. The apply is one KiCad
commit and undo step, every changed item is read back, and nothing is saved.

Items already in the requested state are counted in `already_in_state_count`
and not sent. Requested nets with no track, arc or via at all, whatever
`item_types` asks for, are listed in `nets_without_routing`. UUIDs match in
either case. The revision covers the request itself as well as the items it
resolves to: a reordered list or the default `item_types` spelt out is the
same request, but a net added that selects nothing makes the plan stale.

It refuses before any write:

| Condition | Error kind |
| --- | --- |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| KiCad's reply to a `uuids` selection holds an item that wasn't requested | `plan_blocked` naming it |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, the request (`uuids`, `nets` or `all`, and `item_types`), the items it resolves to, or `locked` changed since the dry run | `stale_target` |
| `dry_run: false` without `expected_plan_revision` | `invalid_argument` |
| The board is not open in KiCad | `wrong_document` |

The request is resolved on the board before the revision is compared. So a
UUID from the dry run that is no longer a track, arc or via on the board is
`plan_blocked`, even though the board also changed (`stale_target`). A caller
that retries on `stale_target` should stop on `plan_blocked`.

A commit KiCad refuses is dropped and reported as `plan_blocked` once the
original lock states read back. After a commit, every selected item is read
back, those already in the requested state included. A readback that does not
match the plan, or a publish or drop KiCad does not acknowledge, is
`mutation_outcome_uncertain`, with the `uuids` to inspect before retrying. An
unacknowledged publish is never rolled back blindly. A read inside the commit
that gets no reply drops the commit, and is uncertain only if KiCad doesn't
confirm the drop. A lost `BeginCommit` reply leaves no commit to drop, so it is
uncertain too: no update was sent, but the commit may still be open. A missing
`GetItems` reply, or one naming another board, is refused, not read as a board
without routing. A `GetItemsById` reply naming another board is refused too,
and the board text must name the requested board. These refusals come before
anything is planned, as `handler_error`: KiCad shouldn't send such a reply.

A reply that arrives late inside the commit is recovered as
`set_via_positions` recovers one:
Copperpour drops the commit, KiCad confirms the drop, and the board text
reads back as it was before the commit. That is `ipc_batch_recovered`, with
the board unchanged and `retry_safe: false`. Run a fresh dry run rather than
repeating the apply. `plan_blocked` is kept for a refused commit whose original
lock states read back through the ordinary drop.

`export_specctra_dsn` keeps locked straight tracks and through vias as fixed
routing and refuses any unlocked one, so lock the copper to keep and remove the
copper to re-route before exporting. It refuses routed arcs and blind, buried
or micro vias whether locked or not: locking one does not make a board
exportable. Before this tool, locking needed KiCad's GUI.
