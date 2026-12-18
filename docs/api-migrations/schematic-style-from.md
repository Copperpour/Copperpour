### Copy a placed symbol's field positions and text style with `style_from` (minor release)

In `edit_schematic_component` or any `batch_edit_schematic_components` edit,
give `"style_from": "R1"` to copy from R1 on the same saved sheet. Omit it to
keep the previous behavior. The source must have one placed unit and at most
one sheet instance. A missing or ambiguous source refuses the whole call before
writing. Batch sources come from the sheet before the first edit. If another
save changes the sheet before a copy commits, reload it and check the source
and target again before retrying.

On a target with several placed units, select one with `unit`. The field offsets
turn and reflect with the body. Fields with the same name copy text rotation
and justification relative to the symbol, height, width, bold and italic.
The copy neither adds fields nor changes values or visibility. As with other
placement edits, a target on a reused sheet changes in every instance.

Explicit `field_placements` settings override the copy, one setting at a time.
For example, `{"reference":"R2","style_from":"R1","field_placements":{"Value":{"x":80,"hide":true}}}`
keeps the copied y coordinate, sets x to 80 mm and hides the Value text.
An explicit `size` sets both dimensions unless you give `width` too.
