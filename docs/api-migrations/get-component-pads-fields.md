### `get_component_pads` takes `fields` (minor release)

`fields` lists only the named keys of each pad, such as `["number", "net", "x", "y"]`,
out of those the tool already returned; a name outside them is refused with
`invalid_argument`. It works with `pad_numbers` and `nets`, which still choose the pads.
`pad_count`, `source`, `sources` and `source_evidence` stay as they are. Without
`fields`, the tool answers as before.
