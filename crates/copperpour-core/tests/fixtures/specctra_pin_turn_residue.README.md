# Pin turns of rounding noise Specctra fixture

`specctra_pin_turn_residue.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with four of
KiCad's stock `Resistor_SMD:R_1206_3216Metric` added by
`specctra_pin_turn_residue.generate.py` with KiCad 10.0.9's `pcbnew` API (stock footprints
from `KICAD10_FOOTPRINT_DIR`, else `/usr/share/kicad/footprints`), then re-saved with
`kicad-cli pcb upgrade --force`. Pad 1 is on `VCC` and pad 2 on `GND`.

`specctra_pin_turn_residue.native-kicad-10.dsn` is KiCad 10.0.9's
`pcbnew.ExportSpecctraDSN` of that board. Only the absolute output path in the root
`(pcb ...)` atom was normalized to `board.dsn`.

`specctra_pin_turn_residue.native-kicad-10.freerouting-2.6.0.ses` is Freerouting 2.6.0's
unedited session for that DSN, read as `board.dsn` (`-mp 2`; 0 incomplete connections, 0
clearance violations, 2 vias). JAR SHA-256
`a2929fe37767a71d119f52ac99a1615a9aa2b0538742fa514ddafd72a7785729`, OpenJDK 25.0.5.1.

KiCad saves a footprint's angle and its pads' angles to ten significant digits each, and a
pin's `(rotate ...)` is their difference to six. The rounding can put KiCad's difference
and Copperpour's on either side of a full turn or of a printed digit (#1933).

| Ref | Side | Angle set | Pads' own angle | KiCad 10.0.9 | KiCad 11.0.0-rc1 | Copperpour |
|---|---|---|---|---|---|---|
| R3 | front | -91.335421355 | 0 | `360` | `360` | 0 |
| R4 | back | -96.75928453881639 | 0 | `360` | `360` | 0 |
| R5 | back | -74.18462899373655 | 0 | `9.99998e-09` | `1e-08` | 0.00000001 |
| R6 | back | 172.1603207 | 100.0005 | `100` | `100` | 100.001 |

The KiCad 11 column is `kicad-cli pcb export specctra` of the same board.

On a board with the same footprint at 1200 angles on each side, a third of them round and
the pads at thirteen angles of their own, no pin turn of either KiCad version is more than
0.001 degrees from Copperpour's, modulo 360. That is one step of the sixth digit at 100
degrees and over.

| File | SHA-256 |
|---|---|
| `specctra_pin_turn_residue.generate.py` | `79a243885683535450082adfab9546f7bf69661d1e55ee3e10fcc3e34217c391` |
| `specctra_pin_turn_residue.kicad_pcb` | `531b01f51fb27804aef5f8420fecd72871a552da28db1f08b0a17a5067b5d138` |
| `specctra_pin_turn_residue.native-kicad-10.dsn` | `bbcede4f9be50d18cb965997548c958dd83ad4737c9e7f2e291009fe62508fbe` |
| `specctra_pin_turn_residue.native-kicad-10.freerouting-2.6.0.ses` | `e469eba72e0e0feb03fc86cb6a591e3daf220c97d9cfef09385feb5ad47cf54f` |
