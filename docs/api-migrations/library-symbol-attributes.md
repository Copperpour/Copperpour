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
symbol takes them from its immediate parent, as `LIB_SYMBOL::Flatten` does, and
`attributes_from` names that parent. A parent that is derived too gives the ones
its own block carries, each one it omits at its default; KiCad writes none there,
so a KiCad-saved library gives the defaults. `attributes_from` is null only when
the parent is not in the library, and the attributes are then the defaults.

Every tool that embeds a library symbol in a sheet now embeds a derived symbol
with these same attributes. It took each one from the nearest symbol in the
chain that carried it, the derived symbol first, so a symbol derived from a
derived symbol could get the root's. `add_schematic_component`,
`batch_place_components`, `add_power_symbol`, `batch_add_power_symbol` and
`apply_template` also copy them onto the symbol they place: on a KiCad-saved
chain whose root is excluded from the board, the
placed symbol was silently left off the board, and now it is on it.
`replace_component` and `update_symbols_from_library` change only the embedded
definition; placed symbols keep their attributes. So `update_symbols_from_library`
can now report such a symbol as updated, without changing what is placed.

`edit_schematic_component` also takes `exclude_from_sim` and `in_pos_files` for
placed symbols, beside `in_bom` and `on_board`, on every placed unit. Its readback
and its full placement replies list `exclude_from_sim` and `in_pos_files` beside
`in_bom` and `on_board`, at the top level and for each unit.

The refusal of a `set_symbol_properties` call without arguments now lists the four
attributes.
