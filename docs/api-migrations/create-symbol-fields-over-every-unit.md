### `create_symbol` places Reference and Value over every unit (patch release)

In a multi-unit symbol, and in a glyph symbol whose power pins move to their own
unit, `create_symbol` placed Reference 2.54 mm above and Value 2.54 mm below unit
1's body alone. Those fields are shared, so on a taller unit they overlapped
the body. They now sit 2.54 mm beyond the tallest extent of all the unit bodies,
power unit included. Single-unit symbols are unchanged. Symbols already in a
library keep their positions; move them with `set_symbol_properties`'
`field_placements`.
