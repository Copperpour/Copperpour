### `apply_copper` takes an item to remove by its place (minor release)

Issue #1973. An entry of `remove` may now be a place instead of a UUID:
`{net, layer, start, end}` for a track or an arc, either end first, and `{net, position}`
for a via. `net` is empty for copper on no net. Any other key is refused.

A place must fit exactly one item of the board, on that net and layer and with each point
within 0.001 mm. One that fits none is `invalid_argument` under `remove[i]` (under
`remove[i].net` when the board has no such net). One that fits several is
`ambiguous_target`, whose `candidates` are UUIDs `remove` takes in its stead. The error
is that of the plan's first fault.

The place is looked up at the dry run and again at the apply. What it finds counts as if
its UUID had been given: the plan and its `plan_revision` are the same, and a place and a
UUID that name one item are a repeat. An apply is refused when the place now fits another
item (`stale_target`), none or several.
