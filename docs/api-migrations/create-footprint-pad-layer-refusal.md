### `create_footprint` refuses an unsupported pad layer as `invalid_argument` (minor release)

The `pads[].layers` schema now lists the layers `create_footprint` writes (`F.Cu`,
`B.Cu`, `F.Paste`, `B.Paste`, `F.Mask`, `B.Mask`, `*.Cu`, `*.Mask`), the same names
`edit_footprint_pad` accepts, and needs at least one entry. Another layer, such as
`F.SilkS` or `*.Paste`, or an empty list, used to return a generic `handler_error`; it
now returns `invalid_argument` with `error.field` naming the entry, for example
`pads[0].layers[1]`, or the list, `pads[0].layers`, when it is empty. Nothing is
created. Use the listed names, or omit `layers` for the default set.
