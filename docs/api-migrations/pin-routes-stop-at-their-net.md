### `connect_pins`, `batch_connect_pins` and `add_schematic_connection` draw clearer routes (minor release)

`connect_pins`, `batch_connect_pins`, and `add_schematic_connection` now rank candidate
routes by symbols crossed, then label and field text runs crossed, then wires crossed,
then new wire length, with horizontal-first breaking ties. With `detour: true` on
`connect_pins` and `batch_connect_pins`, three-leg routes (middle leg within 10.16 mm of
either pin) are ranked alongside the elbows instead of only after both elbows are
refused, and entering a symbol's pin area counts as a crossing; a straight wire is still
kept unless it is refused or runs through a symbol. All three tools now start a route
where it leaves a wire physically connected to its near pin and stop where it meets a
wire physically connected to its far pin, falling back to the full route if the
shortened one is refused. Arguments, refusal kinds, and refusal reasons are unchanged,
and no other net is ever joined.

Each drawn route now includes `symbols_crossed`, a sorted list of symbol references
whose bodies the route still runs through (or `[]` when none); `already_connected`
replies (verified pin-tip contact, nothing drawn) are unchanged and omit it. It appears
at the top level of `connect_pins` and `add_schematic_connection` replies and on each
entry of `routes` in `batch_connect_pins`. Because shortened routes only draw the new
wire, `path` and `wires` now describe only that new segment and `path` can begin or end
on an existing wire rather than a pin; `connected` still reports the two requested pins
or points.

`preview_block_placement`, `preview_block_order`, and `move_connected` share only the
updated elbow order: when two elbows cross the same number of symbols and text runs,
they now try the one with fewer wire crossings first. Their routes do not stop at
existing wires. `plan_schematic_cleanup` keeps its own score and uses this order only to
break a tie.

No changes are needed for most callers. Update callers only if they assert exact drawn
paths or full reply payloads, or if they assume `path` starts and ends at the requested
pins; read `connected` when you need the requested pins or points.
