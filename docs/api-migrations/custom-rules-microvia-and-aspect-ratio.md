### Custom rules for KiCad 11 microvia stack depth and hole aspect ratio (minor release)

`set_custom_rule` accepts KiCad 11's `microvia_stack_depth` and `hole_aspect_ratio`
constraints. Both are unitless and KiCad's DRC checks inspect only `max`:

- `microvia_stack_depth` limits how many microvias may be stacked on one another. It
  takes a whole-number `max` of `0` or more.
- `hole_aspect_ratio` limits plated hole depth divided by drill diameter. It takes a
  positive `max` that rounds to at least `0.001` at three decimals; KiCad keeps three
  decimals and silently skips zero or negative limits.

On either constraint, `set_custom_rule` refuses `invalid_argument` when `max` is missing
(`constraints[i].max`), when `min` or `opt` is provided (`constraints[i].min` or
`constraints[i].opt`), when `hole_aspect_ratio` `max` rounds below `0.001` at three
decimals, or when `microvia_stack_depth` `max` is negative or fractional. Pass only
`max` with a valid value; existing `invalid_argument` refusals for `items`,
`reference_layer` and `reference_net` apply to both constraints as well. Negative zero
is written as `0`.

KiCad 10 drops a whole rules file that has either constraint. While the board is saved
in a KiCad 10 or older format (`20260206` or earlier, or with no `(version ...)`
header), `set_custom_rule` refuses them with `plan_blocked` and writes nothing. Save the
board in KiCad 11 first, then retry.

A `microvia_stack_depth` or `hole_aspect_ratio` constraint already in the `.kicad_dru`
used to be reported as `'...' is not a constraint type` beside every board. It is no
longer a fault beside a board saved in a format newer than `20260206` for
`list_custom_rules`, `set_custom_rule`, `delete_custom_rule`, `set_layer_constraints`,
`export_specctra_dsn`, `route_specctra_dsn`, `plan_routed_board_import` and
`audit_manufacturing`. `plan_routed_board_import` also counts non-error findings, ignored
checks and per-check limits for both constraints as `unproven` (both default to `error`
in KiCad 11). Beside a KiCad 10 or older board it remains a fault, and the
fault message now explains that KiCad 10 drops the file and recommends saving the board
in KiCad 11 first. With no board file to check against, `set_layer_constraints` and
`route_specctra_dsn` accept both constraints. `delete_custom_rule` can still remove the
offending rule beside an older board.

Checked with KiCad 11.0.0-rc1 and 10.0.9.
