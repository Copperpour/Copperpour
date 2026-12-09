### `compare_schematic_layout` checks pin nets of the selected body style (patch release)

When it compares a sheet against a baseline, `compare_schematic_layout` now
takes the pins for its net check from each placed symbol's selected body style
only, as KiCad does. On a symbol with a De Morgan or other alternate body
style, a pin that only the unselected style draws is no longer named as lost
or gained, and can no longer block the comparison on its own. For example,
deleting the wire at one input of a dual op-amp whose De Morgan style swaps
its inputs now reports `would lose [IC1 pin 2]` instead of
`would lose [IC1 pin 2, IC1 pin 3]`. Every tool that checks its result with
the same comparison reads pins the same way, such as `preview_block_placement`,
`preview_block_order`, `move_region` with `include: "all"`,
`rotate_schematic_component` with `autoplace_fields` and
`autoplace_schematic_fields`, so it can accept a change that only such a pin
would have refused. The score terms, arguments and response fields are
unchanged.
