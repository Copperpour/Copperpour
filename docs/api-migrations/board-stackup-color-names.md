### `get_board_stackup` names colors on KiCad 11 (minor release)

On KiCad 11 and later, a layer of `get_board_stackup` has a `color`: the name the board
gives it, such as `Green`, or the `#RRGGBBAA` text of a custom color. Solder mask,
silkscreen and dielectric layers can have one; a dielectric's is its first sub-layer's.
It is the value `set_board_stackup` reports, so a color written to a closed board can be
checked once KiCad has opened it.

A layer with no specified color has no `color` key. On KiCad 10 no layer has one, as
before: its API sends only an RGBA value, which does not say which color the board
names. No other response field changes.
