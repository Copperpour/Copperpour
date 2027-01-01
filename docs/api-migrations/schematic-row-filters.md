### `list_schematic_components` and `export_netlist_summary` take `include_power` and `references` (minor release)

Two optional arguments narrow `components` in both tools. `include_power: false` leaves
out power symbols and flags, whose references start with `#`; the default is `true`.
`references` lists only the symbols named, by the reference saved on that sheet and in
the same letter case, and refuses a reference not on the sheet with `invalid_argument`.
A reference several symbols or units share lists each of them, so `U?` lists every
symbol still numbered `U?`. Given both, a symbol must meet both: a power symbol named in
`references` is not listed when `include_power` is `false`.

`count` and `component_count` count the symbols listed. In `export_netlist_summary`,
`nets`, `net_count` and each listed pin's net do not change. Without the new arguments,
both tools answer as before.
