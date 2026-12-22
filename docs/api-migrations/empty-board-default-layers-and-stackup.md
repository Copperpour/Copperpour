### `add_layer` and `set_board_stackup` accept KiCad 10's empty new-project board (patch release)

When KiCad 10 creates a new project, it writes a minimal `.kicad_pcb` stub containing
only `(kicad_pcb (version 20260206) (generator "pcbnew") (generator_version "10.0"))`
with no `(layers)`, `(general)`, or `(setup)` blocks until first save. Previously,
`add_layer` failed with `malformed_file` (`"No (layers) section found"`) and
`set_board_stackup` failed with `plan_blocked` (empty copper stack / missing `(setup)`
and `(general)` blocks).

Both tools now treat a missing `(layers)` section on a valid `(kicad_pcb ...)` file as
KiCad 10's default 24-layer (2-copper) table and write the default block on save;
`set_board_stackup` also creates missing `(general (thickness ...))` and `(setup ...)`
blocks. Boards that have a `(general)` block missing `(thickness)` or are not valid
`(kicad_pcb)` files remain refused. Callers need no changes.
