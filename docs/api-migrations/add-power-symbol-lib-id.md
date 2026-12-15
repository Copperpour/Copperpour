### `add_power_symbol` and `batch_add_power_symbol` take `lib_id` (minor release)

Issue #854. Both tools take an optional `lib_id`, such as `MyPower:GND`, that names the
power symbol to place. `power_net` stays the rail name and is written as each symbol's
Value. A `lib_id` whose definition has no power flag is refused as `invalid_argument` on
`lib_id` before anything is written. The symbol is not resolved, and `lib_id` not checked,
when `add_power_symbol` finds the pin already on the rail, or when
`batch_add_power_symbol` has nothing to place because every pin is already on the rail or
every stub is blocked; those calls answer as before.

When `lib_id` is omitted, the tools now use the library symbol of the first power
symbol on the sheet being edited whose Value is `power_net`, skipping an instance drawn
from a sheet-local copy of its definition. The definition must have exactly one pin:
a power output for `PWR_FLAG`, or a net-naming power input for other rail names.
Only when the sheet has no such match do they place
`power:<power_net>`, as before. A sheet that already draws `GND` from a project library
therefore gets that library's symbol, where it used to get KiCad's stock `power:GND`.
Pass `lib_id: "power:<power_net>"` to keep the stock symbol.

A reply that places a symbol reports the choice in `lib_id_source`: `argument`,
`existing_symbol` or `default`. `batch_add_power_symbol` also reports each placed
symbol's saved `lib_id` in `groups[].symbol.lib_id`.

An empty `power_net` is now refused as `invalid_argument` before the call runs; it used
to fail as `plan_blocked` when `power:` could not be resolved.
For placement on a named pin, a symbol with the wrong number of pins is refused on
`lib_id` when the caller supplied it, or on `power_net` otherwise.

For a rail whose name no library symbol has, pass a stock symbol with the rail as
`power_net`, for example `lib_id: "power:VCC"` with `power_net: "+24V_ISO"`. This replaces
the earlier advice to use `add_schematic_component`.
