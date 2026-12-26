# Specctra fixture with pads of fractional micrometre sizes (#1916)

`specctra_fractional_pad_sizes.kicad_pcb` is `specctra_two_resistors.kicad_pcb`
with six of KiCad's stock `Capacitor_SMD:C_0603_1608Metric`, their pads set to
the shapes and sizes below, pad 1 on `VCC` and pad 2 on `GND`. It was made and
saved by KiCad 10.0.9's `pcbnew` API with
`specctra_fractional_pad_sizes.generate.py`, then re-saved with
`kicad-cli pcb upgrade --force`:

```text
python3 specctra_fractional_pad_sizes.generate.py
```

## Oracle

`specctra_fractional_pad_sizes.native-kicad-10.dsn` was exported from the saved
board by KiCad 10.0.9's `pcbnew.ExportSpecctraDSN(board, path)`, and
`specctra_fractional_pad_sizes.native-kicad-11.dsn` by KiCad 11.0.0-rc1's
`kicad-cli pcb export specctra`. Only the output path in the root `(pcb ...)`
identifier was normalized to `board.dsn`.

| Footprint | Shape | Pad 1, µm | Pad 2, µm | What it shows |
|---|---|---|---|---|
| `C1` | rect | 900.4 x 950.6 | 900.4 x 950.6 | corners at 450.2 and 475.3 |
| `C2` | rect | 900.1 x 950.6 | 900.3 x 950.6 | one size to the micrometre, two padstacks |
| `C3` | oval | 900.4 x 950.6 | 950.6 x 900.4 | path width 900.4, ends at 25.1 |
| `C4` | circle | 900.4 | 1234.567 | KiCad 10 prints 1234.57, KiCad 11 1234.567 |
| `C5` | roundrect | 900.1 x 950.6 | 900.3 x 950.6 | as `C2` |
| `C6` | oval | 385.8 x 806.155 | 385.8 x 806.155 | ends at 210.1775: KiCad 10 prints 210.177 |

| File | SHA-256 |
|---|---|
| `specctra_fractional_pad_sizes.kicad_pcb` | `1d9356ec66ac83b38daf0df07feaff264f2d195d390fccd1d358a44ad52e83b9` |
| `specctra_fractional_pad_sizes.native-kicad-10.dsn` | `2ecbb97c7ff59ecdf83ddcfdda7e22afabf3d4f7db134968fec92cec61c32497` |
| `specctra_fractional_pad_sizes.native-kicad-11.dsn` | `acd09dc7061d792f7993958dfe75c10e4e17835d1f1ba7acae41e7377b187a60` |
