### `get_symbol_info` reports a private field under its own name (patch release)

A library symbol's private field, written `(property private "NAME" "VALUE" …)` as in
KiCad's stock `Device:Crystal_GND24`, was reported in `properties` as a field named
`private` whose text was the field's name, and a second private field replaced the first.
`get_symbol_info` now reports each private field under its own name with its own text, as
KiCad reads it, and so does `derive_symbol`'s answer. `properties` keeps its shape. A
caller that read the `private` key finds the field under its name instead.
