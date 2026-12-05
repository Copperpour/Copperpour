# Derive symbol fixture

`derive_symbol_kicad10.kicad_sym` is a library for `derive_symbol` (#834), and
`derive_symbol_kicad10.derived.kicad_sym` is what KiCad 10.0.8 saves after the four
derives of `four_derives_are_written_as_kicad_saves_them`.

## Provenance

1. KiCad 10.0.8's stock `Device:D_Schottky` and `power:GND` blocks, copied unchanged
   into one library and resaved with `kicad-cli sym upgrade --force`.
2. `set_symbol_properties` on `D_Schottky` through Copperpour's served dispatch:
   `footprint` `Diode_SMD:D_SOD-323`, `datasheet` `https://example.com/bat54.pdf`,
   `fields` `{"MPN": "BAT54", "Manufacturer": "Nexperia"}`.
3. `kicad-cli sym upgrade --force` again, then line endings normalised to LF:
   `derive_symbol_kicad10.kicad_sym`.

Then, on a copy, the four `derive_symbol` calls of the test (plain `BAT54J`; `BAT54C`
keeping the footprint and the user fields with new values and the Value `BAT54C`;
`GND_ISO` from `GND`; `AAA` from `BAT54J`), and `kicad-cli sym upgrade --force` of the
result, LF: `derive_symbol_kicad10.derived.kicad_sym`. The tool's output and KiCad's
resave were byte-identical apart from line endings.

SHA-256: `bbbd1e8112f825619b3b0dc230b2dfbda6593713037b11a42c5f03a91a9ef088` (library),
`f8d5af172d394bab72457ad7cbbb7a09eae8851f3acef27660117dcc3047ef8c` (derived).
