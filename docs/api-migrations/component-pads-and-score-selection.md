### `get_component_pads` takes `pad_numbers` and `nets`, and `score_placement` takes `references` and `sheet_name` (minor release)

`get_component_pads` ([#1450](https://github.com/Copperpour/Copperpour/issues/1450)) lists
only the pads that meet `pad_numbers` and `nets`, when given: every pad with a listed
number, those sharing one included, and every pad on a listed net. Given both, a pad must
meet both, and a number and a net that meet on no pad list none. `pad_count` counts the
pads listed. A number no pad of the footprint has, or a net none of its pads is on, is
refused.

`score_placement` scores only the footprints that meet `references` and `sheet_name`,
when given. `sheet_name` takes those whose `sheetname` is that sheet or one below it,
never a footprint with none; a path given without its closing `/` is read with it. A
reference not on the board, or a sheet no footprint is on, is refused. Each footprint
chosen is checked against the whole board: a courtyard overlap counts when either part is
chosen, and a chosen capacitor is judged against any IC. Each finding is about a chosen
part, and `footprints_scored` counts the chosen parts; `footprints_skipped` and the
outline stay the board's, and an `edge_mounted` reference not chosen is not checked. A
saved board that holds a footprint's sheet only as a `Sheetname` property is read with
that footprint on no sheet.

Each refusal is `invalid_argument`. Without the new arguments, both tools answer as
before.
