### Place a library footprint's fields with set_footprint_metadata (minor release)

`set_footprint_metadata` takes `field_placements` (#1080), keyed by field name
(Reference, Value, Datasheet, Description, or a user field). Each entry may set `x`,
`y`, `rotation` and `hide`, the keys `set_symbol_properties`' `field_placements`
takes. It may also set `layer`, `size`, `thickness`, `bold`, `italic`, `knockout`,
`mirrored` and `horizontal_alignment` / `vertical_alignment`, the last three as
`edit_footprint_field` names them. `size` is one number for square glyphs, or
`{width, height}`. A field moved to a back layer is not mirrored by the move, as in
KiCad; `mirror: "auto"` sets `mirrored` from the side of the layer the field ends on.
Absent keys keep what the file has.

Coordinates are the footprint file's own: mm from the footprint origin, y down. Fields
are written as KiCad 10.0.8 writes them: lengths rounded to the nanometre, the angle
in [0, 360), `(hide yes)` after the layer, `(justify left top mirror)` after the font. Turning bold on or off sets a stroke
font's thickness as KiCad's bold toggle does, unless the call gives `thickness`. The
edited fields are read back before the revision-checked write.

The reply lists `field_placements: {field: {previous, current}}` in the same keys for
each field named, and `changed_fields` includes `field_placements` when one changed.
A field the footprint lacks, two fields of one name, a layer name KiCad does not
have, and a KiCad 7 `(fp_text …)` field are refused before writing. The refusal of a
call without arguments now lists `field_placements`.

`get_footprint_info` lists `fields`: each field's name, text and the keys above, in
file order.
