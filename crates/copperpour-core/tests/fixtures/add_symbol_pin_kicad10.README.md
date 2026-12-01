# add_symbol_pin library

The library `add_symbol_pin` writes after three additions to
`delete_symbol_pin_source_kicad10.kicad_sym`, whose symbols were drawn for the tests
and saved by KiCad (see `delete_symbol_pin_kicad10.README.md`).

## Provenance

`add_symbol_pin_added_kicad10.kicad_sym` is the tool's output after the calls of
`pins_are_added_as_kicad_writes_and_orders_them`:

- `DUP` gets pin `2A` (input `EN` at -5.08, -2.54), which KiCad sorts after the two
  pins `2` and before `3`;
- `GATE` gets pin `0` (power_in, no name, at 0, 7.62, angle 270, length 3.81, hidden),
  which sorts first in its unit;
- `DUP` gets pin `4` (output, inverted, `OUT` at 5.08, -5.08, angle 180), which sorts
  last.

KiCad 10.0.8's `kicad-cli sym upgrade --force` (Windows) resaves it byte for byte, apart
from line endings, normalised to LF. KiCad sorts a unit's items on save
(`SCH_IO_KICAD_SEXPR_LIB_CACHE::SaveSymbol`, `SCH_PIN::compare`), so the resave also
checks where each pin went.

SHA-256: `4fdd66e9a20845fc2ae7e22ca89735ce0421886df6f9f38e50f0d8f29a4cdf96`
