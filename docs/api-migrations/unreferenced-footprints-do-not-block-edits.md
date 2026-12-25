### A footprint without a reference no longer blocks live edits of others (patch release)

Issue #1881. When the open board held a footprint whose reference is empty, such as a
logo, these tools refused calls that named another footprint. They now succeed:

| Tools | Answer before |
|---|---|
| `edit_component`, `set_footprint_field`, `set_pad_net`, `set_placed_footprint_models` | `handler_error`: `Cannot read footprint inventory: footprint has no readable reference` |
| `list_footprint_fields` with `reference`, `edit_footprint_field` | `plan_blocked`, with the same reason |
| `delete_component` | `plan_blocked`: `Footprint inventory has an unreadable reference; no delete was sent` |
| `place_component` | `plan_blocked`: `The placement was not written`, although KiCad had placed the footprint |

If an earlier `place_component` call answered that way, look for the part on the board
before placing it again.

An empty `reference` alone still names no footprint in these tools. To edit a footprint
that has none, pass `edit_component` its `kiid` with `reference: ""`; `new_reference` can
then name it. A footprint inventory that cannot be read in full is refused as before.
