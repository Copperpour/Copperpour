### New tool `delete_routing` (minor release)

`delete_routing` (`pcb_copper`) deletes existing tracks, arcs and vias on the
board open in KiCad, selected as `set_routing_lock` selects them: by `uuids`,
by `nets` or with `all: true`, optionally narrowed by `item_types`. It runs as
a dry run by default, and applying needs that dry run's `plan_revision` as
`expected_plan_revision`. The apply is one KiCad commit and undo step, every
deleted UUID is read back as absent, and nothing is saved or refilled.

The response gives the deleted copper per net (track, arc and via counts,
length in total and per layer) and `restore_plan`: the deleted tracks and vias
in `apply_copper`'s argument shape, so a caller can put them back. A blind,
buried or micro via keeps its type and span; a via saved before KiCad 10
(`VT_BLIND_BURIED`) is named blind or buried by its ends, as `apply_copper`
checks them. What `apply_copper` can't recreate is listed in `not_restorable`
and left out of the plan: arcs, copper on no net, and any via KiCad sent
without its padstack, of unknown type, or whose copper differs by layer. The
plan doesn't carry lock state: to lock restored copper again, call
`set_routing_lock` after `apply_copper`. Requested nets with no track, arc or
via at all, whatever `item_types` asks for, are listed in
`nets_without_routing`. UUIDs match in either case.

It refuses before any write:

| Condition | Error kind |
| --- | --- |
| A selected item is locked and `include_locked` is not true | `plan_blocked` with `reasons` |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, the request (`uuids`, `nets` or `all`, and `item_types`) or the items it resolves to changed since the dry run | `stale_target` |
| `dry_run: false` without `expected_plan_revision` | `invalid_argument` |
| The board is not open in KiCad | `wrong_document` |

A commit KiCad refuses is dropped and reported as `plan_blocked` once every item
reads back present. A refused commit after which some items are gone, a commit
after which items are still found, or one whose publish or drop KiCad does not
acknowledge, is `mutation_outcome_uncertain`, with the `uuids` to inspect
before retrying. An unacknowledged publish is never rolled back blindly.

A board read inside the commit, before `DeleteItems`, that gets no usable
reply is not treated as a possible write. The commit is dropped, and once KiCad
confirms the drop the request is `plan_blocked` with nothing deleted. An
unconfirmed drop is `mutation_outcome_uncertain`: the commit may still be
open. A lost `BeginCommit` reply leaves no commit to drop, so it is uncertain
too: nothing was deleted, but the commit may still be open. A `nets` or `all`
selection whose `GetItems` reply carries no typed response, or names another
board, is refused, not read as a board without routing. The board text must
name the requested board too: before planning, a reply naming another board is
refused as `handler_error`, since KiCad shouldn't send one; inside the commit,
it drops the commit with nothing deleted.

The revision covers the request itself as well as the items it resolves to: a
reordered list is the same request, but a net added that selects nothing makes
the plan stale.

The request is resolved on the board before the revision is compared. A
previewed UUID that is gone is `plan_blocked`, even if the board also changed,
so a caller that retries on `stale_target` should stop on `plan_blocked`. The
same holds inside the commit: a requested UUID deleted by another edit after
the check drops the commit, with nothing deleted, as `plan_blocked`.

A readback row KiCad sends without an id can't show that a requested item is
gone, so the deletion is `mutation_outcome_uncertain`, not complete.

Before this, copper could be deleted only one item at a time with
`delete_trace` and `delete_via`. With `set_routing_lock`, a caller can now
prepare a board for the Specctra round trip from Copperpour: delete the copper
to re-route, lock the rest, then export. The export keeps locked straight
tracks and through vias as fixed routing. It still refuses routed arcs and
blind, buried or micro vias, locked or not.
