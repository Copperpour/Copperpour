### `query_pcb_items` reports groups and takes `expand_groups` (minor release)

Groups leave `not_covered`: each row names its group, and `groups` reports the groups.
Read those instead of `not_covered`'s `groups` count. `complete` now also needs every
group in `groups` whole. With `kinds`, the groups are read too, so a KiCad that will not
list them fails the read, as does one that answers without its `GetItemsResponse`, with
`kinds` or without.

Every row has `group`: the UUID of the group that holds the item directly, or null. It
is read from the group's `items`; an item's own `parent` is its container, the board or
a footprint, never a group.

`groups` has an entry, by UUID, for each group that holds a shown row, directly or
through the groups inside it, and for each group inside one of those: `uuid`, `name`,
`locked` (null on KiCad before 10.0.7, which added it to `Group`), `group` (the group
that holds it, or null), `whole`, `missing_count`, `missing_shown`, `missing_truncated`
and `missing`. A group is `whole` when none of its direct member items is missing and
every group inside it is whole.

`missing` names the member items that are not shown rows, at most 20 by UUID, each as
`uuid`, `class` and `reason`. `reason` is `outside` (read, but outside the region, the
match or a filter), `cut` (left out by `limit`), `not_listed` (a class KiCad lists
that this answer does not: a dimension or a board point, say) or `unread` (in no list
the query read). `class` is the item's `kinds` value for a class this answer lists
(`track`), the key `not_covered` uses for one it does not (`points`), and null when
`unread`.

A group that is not whole is moved whole, or its refusal named, by
`transform_pcb_items` given the top level group's UUID. `expand_groups: true` lists the
rest of it: besides the matches, every other row that passes the filters among the
members of the top level group of each listed row, wherever it lies. Each such row has
`expanded: true` and a `relation` of `crossing` or `outside`, under either match. Rows
come matches first, then the expanded rows, each by the order the rows already take, and
`limit` cuts the expanded rows before any match.

Group entries are not items: `total`, `shown` and `limit` count rows, each item once,
however deeply its groups nest, and `crossing_count` counts what crosses the region's
edge, not rows.

A tuning pattern's members show no group: `GetItems` lists only `board->Groups()`, and
KiCad keeps a tuning pattern apart from them. A track in one has `group` null. When
`kinds` is omitted, the pattern is named `unavailable` as `generators` where the board
holds one; with `kinds`, `unavailable` is null. The answer is not `complete` either
way. A group that holds a tuning pattern is never `whole`; the pattern is
`unread`.
