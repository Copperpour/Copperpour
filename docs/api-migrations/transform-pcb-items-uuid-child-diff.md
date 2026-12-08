### `transform_pcb_items` and `set_teardrop_settings` match UUID-bearing children by UUID in board-text readback (patch release)

When KiCad serializes a footprint after a rotation or update, it may reorder
UUID-bearing children such as `fp_line`, `fp_rect`, `fp_poly`, `pad`, and
`property` entries. Previously, post-commit board-text readback paired children
inside a block by position, causing `transform_pcb_items` to report a false
`mutation_outcome_uncertain` (`fp_line[…]/uuid: value changed`) on valid turns.

Both `transform_pcb_items` and `set_teardrop_settings` now pair direct
UUID-bearing children by UUID (while continuing to compare non-UUID children in
order). Pure serialization reorders no longer fail readback, and genuine
additions, removals, or duplicate UUIDs inside a block report the specific child
UUID (`appeared`, `is gone`, or `changed count`) under
`mutation_outcome_uncertain`. No caller action is required.
