# Finely turned back-footprint Specctra fixture

`specctra_back_angles.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with three of
KiCad's stock `Resistor_SMD:R_1206_3216Metric` added by
`specctra_back_angles.generate.py` with KiCad 10.0.9's `pcbnew` API (stock footprints
from `KICAD10_FOOTPRINT_DIR`, else `/usr/share/kicad/footprints`), then re-saved with
`kicad-cli pcb upgrade --force`. Pad 1 is on `VCC` and pad 2 on `GND`.

`specctra_back_angles.native-kicad-10.dsn` is KiCad 10.0.9's
`pcbnew.ExportSpecctraDSN` of that board. Only the absolute output path in the root
`(pcb ...)` atom was normalized to `board.dsn`. KiCad 11.0.0-rc1's
`kicad-cli pcb export specctra` writes the same `(place ...)` lines.

`specctra_back_angles.freerouting-2.5.0.ses` is Freerouting 2.5.0's unedited session for
the Rust writer's DSN of that board, read as `board.dsn` (`-mp 2`; 0 incomplete
connections, 0 clearance violations, 2 vias). The JAR is the one KiCad's Freerouting
plugin installs (SHA-256
`5a5d29a6ce016a545f528c87e39acdc7c8eefebae3edd3bb5832d2178ac8119f`). A session for
KiCad's DSN would not do: Freerouting 2.5.0 merges its `::1` image into the front one.

| Ref | Side | Angle in the board | KiCad's DSN `place` | Freerouting 2.5.0 | Case |
|---|---|---|---|---|---|
| R3 | front | 12.3456789 | `12.3456789` | `12.346` | front angles are written as they are |
| R4 | back | 12.3456789 | `192.3456789` | `192.346` | plus 180, not cut to six digits (#1917) |
| R5 | back | 5.673018312 | `185.6730183` | `185.673` | the sum is cut to ten digits |

Freerouting 2.6.0 returns the angles of the DSN unrounded. Freerouting 2.5.0 rounds them
to three decimals.

## Other angles

`back_place_angles_are_the_ones_kicad_writes` pins angles this board leaves out. They come
from one board with the same footprint on the back at 321 angles: KiCad 10.0.9's
`ExportSpecctraDSN` and 11.0.0-rc1's `kicad-cli` write the same place angle for each. A
back footprint at a negative angle has its pins refused for reasons of their own (#1880,
#1933), so none is on this board.

| Angle in the board | KiCad's DSN `place` |
|---|---|
| 0 | `180` |
| 180 | `0` |
| -90 | `90` |
| -12.3456789 | `167.6543211` |
| -167.6543211 | `12.3456789` |
| -33.33333333 | `146.6666667` |
| 179.9999999 | `359.9999999` |
| -179.9999999 | `0.0000000999999941` (at 1e-4 and under, sixteen decimals) |

| File | SHA-256 |
|---|---|
| `specctra_back_angles.freerouting-2.5.0.ses` | `7b669f11234913d8ad61e9f294100c43102a7d707345a32dc4cac637a880606c` |
| `specctra_back_angles.generate.py` | `b0b6fd32970130e25f9454be268d1d9823507051d323d50aaf4af9645e69c5ab` |
| `specctra_back_angles.kicad_pcb` | `dec42575266738e3d879f8e56826d67137985baa17ea201e09a7af0bdadcf12e` |
| `specctra_back_angles.native-kicad-10.dsn` | `628742b5befba23a5211074d45c51282cf147a09b64035aa5d154b7cb1f1b129` |
