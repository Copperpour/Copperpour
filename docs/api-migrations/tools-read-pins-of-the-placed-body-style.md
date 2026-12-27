### Schematic tools read only pins of the placed symbol body style (patch release)

Schematic pin, net, wiring, and audit tools previously read a placed symbol's pins from
every body style on its library symbol instead of only the placed style KiCad uses. On
multi-style parts (including stock 74xx/4xxx gates and multi-style op-amps), pin queries
(`get_schematic_pin_locations`, `get_component_nets`, `get_net_connections`,
`get_net_components`, and `export_netlist_summary`) now list each pin once instead of
twice, and `audit_decoupling` counts only the placed style's power pins. Open pins and
single-pin nets are no longer hidden by duplicate pins, so
`validate_component_connections` can change from `valid: true` to `valid: false`, and
`find_single_pin_nets` and `validate_wire_connections` can report open nets or floating
wire ends that were missed.

On parts whose body styles place pins at different positions, `add_schematic_component`
and `add_power_symbol` no longer write a false junction or merge crossing nets at an
unplaced style's pin position. `connect_to_net`, `connect_pins`, `get_pin_net_name`, and
`get_pin_connections` now resolve the drawn pin instead of refusing with
`ambiguous_target`. `add_power_symbol` now accepts a two-style power symbol on a pin and
reuses it on later calls without `lib_id`, and `rename_schematic_net_label` ignores
hidden power pins from unplaced styles instead of refusing with `plan_blocked`. Following
KiCad, an unstated body style defaults to 1, `(body_style 2)` and legacy `(convert 2)`
select style 2, and `(body_style 0)` includes pins of every style.

Two refusals changed message or kind while continuing to refuse and write nothing. When a
requested pin exists only in an unplaced body style, `connect_pins` now refuses with
`stale_target` (`"<ref> has no pin <n> on placed unit <u>"`) instead of `plan_blocked`,
and `batch_connect_pins` still refuses with that reason in `errors`. In
`preview_block_placement`, a supporting part whose placed style draws no pins now blocks
with `"<ref>: only two-pin passive supporting parts can be placed"` instead of `"cannot
measure a block member envelope"`, or returns `invalid_argument` (`"has no pin '<n>' in
the selected unit"`) when a port pin on that part is named.

Parts with a single body style, including multi-unit parts, are unchanged, as are tool
arguments, reply keys, and how files are written. No caller changes are needed unless you
compare stored answers for multi-style parts or rely on the old `connect_pins` refusal
kind.
