# Copy symbol fixture

Libraries for `copy_symbol` (#835).

## Provenance

KiCad 10.0.8's stock libraries, blocks copied unchanged:

1. `copy_symbol_kicad10.source.kicad_sym`: `Transistor_FET:Q_NMOS_GSD` and the `Diode`
   chain `1N4001`, `1N4933` (extends `1N4001`), `1N4934` and `1N4935` (extend `1N4933`),
   in one library with the stock header, resaved with `kicad-cli sym upgrade --force`
   (which only sorted the symbols), line endings normalised to LF.
2. `copy_symbol_kicad10.target.kicad_sym`: `Device:R` alone, with the same header; KiCad's
   resave left it unchanged.
3. `copy_symbol_kicad10.copied.kicad_sym`: the target after the three `copy_symbol`
   calls of `copies_are_written_as_kicad_saves_them` (`Src:Q_NMOS_GSD` as `BSS123`;
   `1N4934` from the source library, with its parents; `1N4933` within the target as
   `1N4933B`), resaved with `kicad-cli sym upgrade --force`, LF. The tool's output and
   KiCad's resave were byte-identical apart from line endings.

SHA-256:

- source `322f919be78514bc70d0e37c3afdab5134f1247340043ce3d4f8671be7b7b3c0`
- target `db1dd3eb60dbcc9e239d107e2d123ee253aefdd841186076e9df39444d4e11c7`
- copied `6ee307ed5644f55c42b38584ebccaeaadbab983bb6b8e779164299154a60fe53`
