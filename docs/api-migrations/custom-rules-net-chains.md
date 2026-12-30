### Custom rules for KiCad 11 net chains (minor release)

`set_custom_rule` accepts KiCad 11's three net chain constraints. A net chain is the
nets of one signal that passes through parts such as a series resistor.

- `net_chain_length` limits the length of the whole chain, and `stub_length` that of
  its branches. Both take `min`, `opt` and `max` in mm, and need `min` or `max`: KiCad
  checks nothing against `opt` alone.
- `return_path` wants zones on a reference layer along the chain. It takes two new
  constraint fields: `reference_layer`, which is required, and `reference_net`, which
  is optional and may use `*` and `?`. KiCad skips a `return_path` with no layer or an
  unknown one without saying so. The tool therefore refuses with `invalid_argument`
  unless `reference_layer` is a copper layer of the board, by either of its names.

KiCad 10 drops a whole rules file that has one of these constraints. While the board is
saved in a format older than net chains (before 20260512), `set_custom_rule` refuses
them with `plan_blocked` and writes nothing. Save the board in KiCad 11, then retry.

A net chain constraint that is already in the file used to be a fault beside every
board. It no longer is beside a board KiCad 11 saved, for `list_custom_rules`,
`set_custom_rule`, `delete_custom_rule`, `set_layer_constraints`,
`export_specctra_dsn`, `route_specctra_dsn` and `plan_routed_board_import`. Beside an
older board it still is, and the fault now says why. With no board file to go by,
`set_layer_constraints` and `route_specctra_dsn` accept it.

`audit_manufacturing` checks the rules file against the board in the same way. A layer
clause that uses the board's own name for a layer is no longer a file it cannot read.

`move_schematic_objects_between_sheets` refuses to rename PCB nets while a `return_path`
names a net.

Checked with KiCad 11.0.0-rc1 and 10.0.9.
