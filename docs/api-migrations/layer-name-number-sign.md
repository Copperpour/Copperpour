### A layer name with a `+` before its number is refused (patch release)

`User.+1` and `In+1.Cu` passed the check for a KiCad layer name, because Rust's integer
parse takes a leading `+` (#1277). `add_layer` wrote them, and KiCad 10.0.8 does not load
the board: "Layer 'User.+1' in file 'board.kicad_pcb' at line 31 is not in fixed layer
hash." They are now refused, as `User.01` and `In01.Cu` already were. `add_layer` returns
`invalid_argument` on `layer_name` and leaves the board as it was; `get_footprint_info`'s
`graphics_layer` and `set_footprint_graphics`' `selector.layer` return `invalid_argument`
on that field. `update_footprints_from_library` refuses a library footprint with an item
on `In+1.Cu`, as it refuses one on `In01.Cu`, an inner layer the board lacks; before, it
took the layer for `In1.Cu`. Write the number without a sign.
