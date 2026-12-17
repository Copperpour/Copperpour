### Hiding a schematic field with an inline position (patch release)

`edit_schematic_component` and `batch_edit_schematic_components` now insert
`(hide yes)` on its own line even when `(at …)` shares the property's line.
Keep using `hide: true` in `field_placements`. If another token followed the
position on that line, showing the field again leaves a line break before
that token.
