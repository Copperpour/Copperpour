### `set_routing_net` and `delete_routing` list at most `limit` UUIDs (minor release)

Issue #1844. `set_routing_net`'s `changed_uuids` and `delete_routing`'s `deleted_uuids`
hold the first `limit` items, 50 by default; `changed_count` still counts all of them, and
`changed_shown` and `changed_truncated` say how many are listed, as in `set_routing_lock`.
`delete_routing`'s `not_restorable` holds the first `limit` items too, with
`not_restorable_count`, `not_restorable_shown` and `not_restorable_truncated` beside it.

`limit` bounds only these lists. `restore_plan` still holds every deleted track and via
`apply_copper` can recreate, the plan revision covers every selected item, and the commit
takes every item it changes or deletes, so an apply may pass another `limit` than its dry
run. A `mutation_outcome_uncertain` answer still names every UUID to inspect.

A caller that reads these lists past 50 items passes a `limit` of at least
`changed_count`, or `not_restorable_count`.
