### `replace_component` takes `update_fields` (minor release)

`replace_component` takes `update_fields`, a list of field names (for example
`["Value", "Footprint", "Datasheet", "Description", "MPN"]`) that take the new symbol's
text, as KiCad 10's Change Symbol does with "Update field text" the only update option
ticked (#994). A listed field the part has gets the library text and keeps
its position, visibility and style; a listed custom field the part lacks is added as
the library has it, at the library field's position mapped through the symbol's
position, rotation and mirror, as KiCad saves it. A field empty in the new symbol or
missing from it, and a power symbol's Value, keep the placed text. The text comes from
the sheet's embedded copy of the new symbol when the sheet already has one; run
`update_symbols_from_library` first if the library changed.
`Reference`, `ki_` names, a name listed twice and a non-list are refused before anything
is written. A placed unit that lacks a listed Value, Footprint, Datasheet or
Description field is refused as `malformed_file`, also before writing.

The answer reports `updated_fields` (`previous`, the first placed unit's text, and
`current` per field), `added_fields` and `kept_fields` (with the reason) when
`update_fields` is given. Without it nothing changes: every field keeps its text, as
before.
