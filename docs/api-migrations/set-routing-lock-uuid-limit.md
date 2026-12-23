### `set_routing_lock` lists at most `limit` changed UUIDs (minor release)

Issue #1816. `changed_uuids` holds the first `limit` changed items, 50 by default;
`changed_count` and `changed` still count all of them, and `changed_shown` and
`changed_truncated` say how many are listed. `limit` bounds only the list: the plan
revision covers every selected item and the commit every changed one, so an apply may pass
another `limit` than its dry run. A `mutation_outcome_uncertain` answer still names every
UUID to inspect.

A caller that reads `changed_uuids` past 50 items passes a `limit` of at least
`changed_count`.
