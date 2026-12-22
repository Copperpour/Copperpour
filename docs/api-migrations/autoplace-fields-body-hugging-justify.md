### `autoplace_fields` tries body-hugging justification on left and right sides (patch release)

Field autoplacement (`autoplace_schematic_fields` and `autoplace_fields: true` in
component placement tools) previously only generated centred (`justify: []`) stacks
sized to the widest moving field on a side. A shorter field such as `Reference` then
floated half the `Value`'s width away from its own body, which could trigger
`would_label_neighbour` near a close neighbouring part and leave the fields on top of
their own body (`field_own_body_overlap`).

When a centred stack on the left or right side does not clear, the planner now also
tries a body-hugging justified candidate (`justify right` on the left side, `justify
left` on the right side, accounting for symbol orientation) and `move_field` writes the
requested `(justify …)` clause. `clearance()` also rejects real intersections with a
neighbour's body. Callers need no input changes.
