### Set a library symbol's exclude-from attributes (minor release)

`set_symbol_properties` and `create_symbol` take `exclude_from_sim`, `in_bom`,
`on_board` and `in_pos_files` (#1081): the checkboxes of KiCad's Symbol Properties
(Exclude from simulation, bill of materials, board, position files), named as the
file names them. `set_symbol_properties` writes each one over its token, or where
KiCad writes it when the file omits it, reads it back, and reports
`attributes: {name: {previous, current}}`. An omitted attribute reads as KiCad's
default: nothing excluded. A derived symbol is refused, naming its parent: KiCad
writes these attributes for root symbols only.

`create_symbol` writes the ones given and leaves nothing excluded otherwise, as before.
`get_symbol_info` reports `attributes`, the values a placement takes. A derived
symbol takes them from its parent when that is a root, and `attributes_from` names
that parent. When the parent is derived too, the defaults apply and
`attributes_from` is null, as `LIB_SYMBOL::Flatten` makes it.

`edit_schematic_component` also takes `exclude_from_sim` and `in_pos_files` for
placed symbols, beside `in_bom` and `on_board`, on every placed unit. Its readback
and its full placement replies list `exclude_from_sim` and `in_pos_files` beside
`in_bom` and `on_board`, at the top level and for each unit.

The refusal of a `set_symbol_properties` call without arguments now lists the four
attributes.
