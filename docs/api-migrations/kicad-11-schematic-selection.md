### `get_editor_selection` and `mutate_editor_selection` read KiCad 11 schematic items (patch release)

On KiCad 11, both tools answered `unsupported_capability` when anything but a label was
selected in the schematic editor. `mutate_editor_selection` could answer so after KiCad
had already changed the selection, when the change itself selected such an item. They
now report every selected item that has a KIID, with these `object_type` values:

- `schematic_line` for a wire, bus or graphic line, as before the KiCad 11 rename
- `schematic_symbol`, `schematic_pin`, `schematic_sheet`, `schematic_sheet_pin`
- `schematic_junction`, `schematic_no_connect`, `schematic_bus_entry`
- `schematic_text`, `schematic_text_box`, `schematic_table`, `schematic_table_cell`
- `schematic_shape`, `schematic_image`, `schematic_rule_area`, `schematic_group`

A selected field (a symbol's reference or value, for example) or ERC marker still fails
the whole call with `unsupported_capability`, because KiCad sends it without a KIID of its
own. For a field, select the symbol, sheet or label that owns it instead; deselect an ERC
marker in the editor. Callers need no change. KiCad 10 is unaffected.
