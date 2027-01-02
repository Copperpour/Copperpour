### `set_solder_mask_settings` marks the board's vias filled and capped (minor release)

`set_solder_mask_settings` takes one more optional argument, `vias_filled_and_capped`,
which sets both `(capping …)` and `(filling …)` in the board file's `(setup …)`
(IPC-4761 type VII). Left out, both are kept. A board saved in a format older than
20250228 refuses the argument as `plan_blocked`. Like the other board values it is
`invalid_argument` beside `mask_to_copper_clearance_mm`.

`get_solder_mask_settings`, and `before` and `after` of a plan that writes the board, now
hold `vias_filled_and_capped`: true only if both are yes. When the two differ they also
hold `via_capping` and `via_filling`. A board whose `capping` or `filling` is neither yes
nor no is now `malformed_file`.

This is the board's default for a via that says nothing itself. KiCad 10's drill,
IPC-2581, ODB++ and STEP exports read only each via's own setting, so tell the fab too.
