# Symbol attributes fixture

Libraries for a library symbol's exclude-from attributes (#1081).

## Provenance

1. `symbol_flags_kicad10.kicad_sym`: KiCad 10.0.8's stock `Device:R` and the `Diode`
   chain `1N4001`, `1N4933` (extends `1N4001`), `1N4934` (extends `1N4933`), blocks
   copied unchanged into one library with the stock header, resaved with `kicad-cli sym
   upgrade --force` (which sorted the symbols), line endings normalised to LF.
2. `symbol_flags_kicad10.flagged.kicad_sym`: the first with `R`'s
   `(exclude_from_sim yes)`, `(in_bom no)` and `(in_pos_files no)`, what
   `set_symbol_properties` writes for them. KiCad's `sym upgrade --force` of it is
   byte-identical apart from line endings.

SHA-256:

- library `a556ec7f12b526518b52ca2b37cb69d10a85d9be639d94a946dcff46e2cf46c0`
- flagged `0bccd63de79f793c2531f2f9f0d1bb46c62f445f7b1cac55bf01dcb61b2b9bee`
