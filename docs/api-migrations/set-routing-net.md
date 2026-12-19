### New tool `set_routing_net` (minor release)

`set_routing_net` (`pcb_copper`) assigns an existing non-empty board net (`net`) to
existing tracks, arcs and vias on the board open in KiCad, selected as
`set_routing_lock` and `delete_routing` select them: by `uuids`, by `nets` or with
`all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`). It runs as a
dry run by default; applying requires that dry run's `plan_revision` as
`expected_plan_revision`. The apply runs in one checked KiCad commit and undo step, reads
back every selected item by UUID, preserves lock state and all non-net properties, and
never saves or refills zones (`refill_required_before_drc: true` when copper changes).

Items already on `net` are counted in `already_on_net_count` and left out of the update
while still bound into `plan_revision` and post-commit readback; applying when nothing
needs to change checks for an unresolved commit (`check_staged_read`) and returns
`unchanged: true` without opening a commit. Requested source nets with no track, arc or
via of any kind are listed in `nets_without_routing`, and the response summarizes the
changed items' prior nets in `previous_nets` and `locked_changed_count`. UUIDs match in
either case.

It refuses before any change stays applied:

| Condition | Error kind |
| --- | --- |
| `net` is empty, whitespace-only, unknown on the board, or has netcode 0 | `invalid_argument` (`field: "net"`) |
| A selected item whose net would change is locked (or of unknown lock state) and `include_locked` is not true | `plan_blocked` with `reasons` |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, target net (different net requested, or netcode changed / net removed inside the commit), `include_locked`, selector (`uuids`, `nets` or `all`, and `item_types`) or selected items changed since the dry run | `stale_target` |
| KiCad stores changed items on another net while preserving all other properties, and a second verified commit restores the originals | `plan_blocked` naming each overridden item |

If the commit, drop, readback or restoration cannot be confirmed, or if readback shows a
non-net property or an already-on-net item changed, the call returns
`mutation_outcome_uncertain` naming the affected UUIDs to inspect before retrying. An
unresolved prior commit blocks applies (including no-op applies) with
`ipc_outcome_unknown`.
