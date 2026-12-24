### Pin-route `detour` and `batch_add_no_connect` `pins` (minor release)

`connect_pins` and `batch_connect_pins` accept an optional `detour` boolean, defaulting
to `false`. Replies add `wires` and `junctions_added` on `connect_pins`, and `routes`
when at least one route is drawn and `hint` on `batch_connect_pins`. When a route is
refused without `detour`, the refusal `reasons` are unchanged, and `connect_pins`
appends a sentence noting that `detour: true` exists and none was tried. On a sheet with
a near-axis diagonal wire no route can be checked, so detours are not tried and the
refusal does not mention `detour`.

`batch_add_no_connect` accepts an optional `pins` array of `{reference, pin_number?}`
entries, and `positions` is now optional when `pins` is given. Replies to `pins` calls
include `already_present` and `skipped` in addition to `added_count`, `added`, and
`errors`. Calls with `pins` place flags where KiCad reads the pin, ignoring the fraction
of a symbol's saved angle. They are refused as `plan_blocked`, with nothing written, when
a placed symbol has an angle KiCad cannot load or more than one saved position. Calls
using only `positions` behave as before.

Existing callers need no change unless they compare full reply objects or refusal message
strings for exact equality.
