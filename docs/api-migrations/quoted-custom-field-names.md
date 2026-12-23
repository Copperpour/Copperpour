### New custom fields cannot have a name wrapped in double quotes (patch release)

Issue #1780. `edit_schematic_component`, `batch_edit_schematic_components` and
`batch_place_components` wrote a `fields` key such as `"\"LCSC Part\""` as it was, so the
quotes became part of the field's name and `kicad-cli sch export bom --fields "LCSC Part"`
did not find it. A new field with such a name is now `invalid_argument`, and the message
gives the name without the quotes if that is a custom field's name. `add_schematic_component`
does the same. `batch_edit_schematic_components` creates fields, and so refuses this, only
with `create_missing: true`.

The two edit tools refuse the whole call and write nothing. `batch_place_components` refuses
that entry. A field that already has such a name, on the placed symbol or in the library
symbol being placed, can still be set, and `remove_fields` still removes it.
