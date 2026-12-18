### Live placements refuse pad outlines that miss the pad (patch release)

After a flip, KiCad can return a pad's old copper outline even on its new layer.
If the outline misses the live position of a centred pad, `move_component`,
`rotate_component`, `set_component_placements`, `align_components`, `repeat_layout`
and `transform_pcb_items` now return `plan_blocked` before writing. This includes
previews and, where supported, `allow_copper_conflicts: true`. That option only
overrides conflicts the check could identify. Save the board and reopen it in
KiCad before retrying. Saving alone may leave the old outline in use.

This check cannot detect stale outlines for off-centre pads or when the old
outline still covers the pad's position. A second `flip_component` can also
detect stale padstack presence, as before.
