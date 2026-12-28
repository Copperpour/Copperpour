### Five board tools state their selector rules in the handler, not the schema (minor release)

Issue #2037. `set_via_positions`, `set_routing_lock`, `delete_routing`,
`set_routing_net`, and `transform_pcb_items` dropped top-level `oneOf` and `anyOf`,
which hid them or their arguments in some clients. Names, arguments, valid results, and
refused combinations (`invalid_argument`) are unchanged; rules are in each tool
description.

On conflicting arguments (`nets` with `all`, or `offset` with `rotation`), `field` now
names an argument instead of `arguments`, and `reason` says what to give (for example
`give exactly one of uuids, nets or all`) instead of quoting the schema. On a missing
selector or offset, `field` still names it, while `reason` now says how the arguments go
together, instead of `"uuids" is a required property`. Both now include `outcome` with
status `failed`.
