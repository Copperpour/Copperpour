### Add `add_symbol_pin` (minor release)

`add_symbol_pin` (toolset `library_maintenance`) adds one pin to an existing library
symbol, the counterpart of `delete_symbol_pin` agreed on #716. It takes the properties
`create_symbol` takes for a pin (`number`, `name`, `type`, `style`, `x`, `y`, `angle`,
`length`, `hide`), into a `unit` and `body_style` the symbol already draws (default 1
and 1). The pin is written as KiCad writes one, where KiCad's save puts it, with the
name and number text size of the symbol's first pin (1.27 mm without pins).

Refused before writing:

- a number another pin already has, unless the two are in different body styles, the
  pins KiCad's symbol checker reports as duplicates;
- a unit and body style the symbol does not draw;
- a derived symbol, whose pins are its root's.

The answer gives the `added` pin and `derived_symbols`, the symbols that extend this
one and so get the pin too. `warnings` names a pin off the 1.27 mm grid.
