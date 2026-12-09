# Fractional net-class Specctra fixture

`specctra_fractional_rules.native-kicad-10.dsn` is KiCad 10.0.8's own Specctra
DSN of `specctra_two_resistors.kicad_pcb` with two net classes, exported by
`pcbnew.ExportSpecctraDSN` from `specctra_fractional_rules.generate.py`
([#1324](https://github.com/Copperpour/Copperpour/issues/1324)). Only the root
`(pcb ...)` design name was normalized to `board.dsn`. The script sets the
classes through the `pcbnew` API in memory and does not save the board:

| Class | Nets | Track width | Clearance | Via |
|---|---|---|---|---|
| Default | `GND` | 0.1524 mm (6 mil) | 0.1524 mm | 0.6 / 0.3 mm |
| `Power` | `VCC` | 0.2032 mm (8 mil) | 0.1524 mm | 0.6 / 0.3 mm |

KiCad writes the rules in micrometres with their fraction (`%.6g`), and
declares `(resolution um 10)`: `(width 152.4)` and `(clearance 152.4)` in the
structure rule and in `kicad_default`, and `(width 203.2)` in `Power`. It
names a via after its size, so both classes use `"Via[0-1]_600:300_um"`.
