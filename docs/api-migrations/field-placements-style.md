### `field_placements` sets a field's text size, justification, bold and italic (minor release)

Each `field_placements` entry of `edit_schematic_component` and
`batch_edit_schematic_components` now also takes `size` (text height in mm, also the
width unless `width` is given), `width`, `justify` (`{"horizontal": "left" | "center" |
"right", "vertical": "top" | "center" | "bottom"}`), `bold` and `italic`. Each is
optional and left as the file has it when omitted. They are written into the field's
`(effects …)` in KiCad 10's order and layout; everything else the block holds is kept
(#919). A size is rounded to KiCad's 0.0001 mm, and `justify` is stored relative to the
symbol as KiCad stores it. A value of the wrong type, a size outside the 0.001 to 250 mm
KiCad allows, or an unknown justification is refused as `invalid_argument` for that field
and nothing of it is written.

The readback's `field_placements` entries now also report `size`, `width`, `justify`,
`bold` and `italic`, and the requested values are checked after the write like the
position.
