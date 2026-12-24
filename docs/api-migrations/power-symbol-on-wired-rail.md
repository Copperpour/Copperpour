### `add_power_symbol` reports coordinate overlaps and guides wired rails (minor release)

`add_power_symbol` and `batch_add_power_symbol` add overlap reporting for coordinate
placement and clearer guidance when a power stub is blocked:

- `add_power_symbol` called with `x` and `y` now returns `text_overlaps` (the overlaps
  the placed symbol adds) and `bounds_unresolved` (parts whose drawing could not be
  measured), matching placement by pin. The symbol is still placed when it overlaps
  something.
- When `add_power_symbol` by `x` and `y` writes the sheet and the saved symbol cannot be
  found or does not match on readback, it now returns `mutation_outcome_uncertain`
  (matching placement by pin) instead of an ordinary refusal such as `stale_target`.
- When a stub is refused with `plan_blocked`, the message from `add_power_symbol`, and
  from `batch_add_power_symbol` when nothing was drawn, now ends: "If the net already has
  a wire, call add_power_symbol with x and y at a free point on that wire."
- When `batch_add_power_symbol` draws some stubs and refuses others, the reply now also
  includes a `message` with that sentence. Per-pin `errors` do not change.

Tool arguments, stub-refusal `error.kind` (`plan_blocked`), `reasons` and existing
response keys do not change. Callers that compare the full error message text should check
`error.kind` or `reasons` instead.
