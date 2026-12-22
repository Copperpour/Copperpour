# Reference and Value over every unit in `create_symbol`

Call `create_symbol` twice with a new `FieldEnvelope.kicad_sym` as `library_path`,
with the arguments that
`create_symbol_places_reference_and_value_clear_of_every_unit` in
`crates/copperpour-tools-library/src/tools/library/symbol_tests.rs` builds:

- `ENVELOPE`: unit 1 with two automatic pins, unit 2 with six left-side pins
  from y 0 to 12.7 mm, and six left-side `power_pins` from y 0 to -12.7 mm.
- `SPLIT`: an `opamp` glyph whose two power pins, named `VCC_ANALOG_SUPPLY` and
  `GND_ANALOG_RETURN`, move to a generated power unit.

KiCad 10.0.9 on Linux produced the fixture with:

```sh
kicad-cli sym upgrade --force -o create_symbol_field_envelope_kicad10.kicad_sym FieldEnvelope.kicad_sym
```

A second resave produced identical bytes.

SHA-256 of `create_symbol_field_envelope_kicad10.kicad_sym`:
`ed7135f307799869d1b52854a0b6da3ce86ade964a0f29eda17872e74b35e59b`.

## Cases

Body heights are the y extents of each unit's rectangles and polylines in the
resaved file (mm, y up).

| Symbol | Unit | Body y | Reference y | Value y |
|---|---|---|---|---|
| `ENVELOPE` | 1 | -3.81 to 3.81 | 17.78 | -17.78 |
| `ENVELOPE` | 2 | -2.54 to 15.24 | | |
| `ENVELOPE` | 3 (power) | -15.24 to 2.54 | | |
| `SPLIT` | 1 (triangle) | -5.08 to 5.08 | 27.94 | -27.94 |
| `SPLIT` | 2 (power) | -25.4 to 25.4 | | |

Before the fix, Reference and Value sat 2.54 mm beyond unit 1 alone: at 6.35 and
-6.35 in `ENVELOPE` and at 7.62 and -7.62 in `SPLIT`, inside the taller units.
