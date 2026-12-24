### Field autoplacement avoids pin numbers, and overlap checks report text on them (minor release)

`autoplace_schematic_fields`, along with `autoplace_fields: true` in
`add_schematic_component`, `batch_place_components`, and `rotate_schematic_component`,
could move Reference or Value text onto a chip's pin numbers and no-connect marks while
`check_schematic_overlaps` reported nothing there.

- Drawn pin numbers, pin names drawn outside their symbol's body, and no-connect marks
  are now obstacles for proposed positions. A field already on one is no longer
  `already_clear`: if the tool may move it, it gets a proposal, `no_clear_side`, or
  `would_label_neighbour`.
- When no side of the symbol is clear, the tool also tries the corners above and below
  the body: aligned with the body's left or right edge, or further out where pins leave
  that side. Those proposals set `justify`. A field that got `no_clear_side` or
  `would_label_neighbour` can now get a proposal. Since the tool places a symbol's two
  fields together, an already-clear proposal can also change when the other field's does.
- `check_schematic_overlaps` and `check_placement` return `pin_text_overlap` when a label
  or visible field overlaps a drawn pin number or a pin name drawn outside its symbol's
  body. `a` is the label or field, `b` is the pin text (as in `wire_pin_text_overlap`),
  and `bounds_a` and `bounds_b` give both boxes in millimetres. Text over a pin name
  inside a body is still reported by the entry for that body.
- `check_placement` now also returns `wire_pin_text_overlap` and `pin_text_unresolved`,
  matching `check_schematic_overlaps`.

`overlap_count` includes the new entries, so a sheet that reported zero can now report
findings. Pin text listed in `pin_text_unresolved` is neither checked nor treated as an
obstacle. No finding reports text on a no-connect mark. A `rotate_schematic_component`
turn with `autoplace_fields: true` does not refuse when an unapproved field lands on pin
text. Arguments, the clearance reports of the authoring tools, and
`compare_schematic_layout` do not change.
