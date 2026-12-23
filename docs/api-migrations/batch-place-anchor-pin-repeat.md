### `batch_place_components` takes `anchor_pin` and `repeat` (minor release)

Each entry accepts two new optional arguments:

- `anchor_pin`: a pin number on the entry's unit. `x` and `y` are then where that pin's
  tip goes, snapped to the 1.27 mm grid, instead of the symbol origin. Entries with the
  same `y` put those pins in one row, and entries with the same `x` in one column. The
  placed entry reports `anchor_pin` with `pin_number`, `x` and `y` read from the saved
  file. The symbol origin itself can be off the grid if the library pin is.
- `repeat`: `{count, dx, dy}` places `count` copies, from 2 to 100, each `dx` and `dy` mm
  from the one before. The step is snapped once, so the pitch is even. A numbered
  `reference` counts up; any other is used for every copy as given.

A pin number the unit does not have, or a step that snaps to 0 on both axes, refuses the
entry with `invalid_argument`. A pin number at several positions refuses it with
`ambiguous_target`, and pins that cannot be read refuse it with `plan_blocked`. If one
copy of a repeated entry is refused, none of its copies is placed.

`outcome.requested`, `completed` and `failed` count symbols, so a repeated entry counts
once per copy. `outcome.retry.item_indexes` still names entries. Calls without the new
arguments behave as before.
