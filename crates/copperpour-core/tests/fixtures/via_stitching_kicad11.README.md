# Board with KiCad 11 via stitching areas

`via_stitching_kicad11.kicad_pcb` is the board behind the `list_via_stitching_areas`
tests (`crates/copperpour-tools-pcb/src/tools/pcb_via_stitching_areas_tests.rs`).
KiCad 11.0.0-rc1 made and saved it: `kicad-cli api-server` opened a copy of
`zone_stitching_kicad10.kicad_pcb`, created the areas below with `CreateItems`
(`ViaStitchArea`), refilled all zones and wrote the board with `SaveCopyOfDocument`.
Its DRC then gives no error. The expected values in the tests are the settings
KiCad's API gave back for the same areas. SHA-256 of the board:
`6df8f14af4d72d97f661b36c7025a93157de40a17b35802e2e5323db7bf1ad9f`

| Area | Outline (mm) | Settings | Vias |
|---|---|---|---|
| `27c36c42-…` | 102..112 x 66..77 | stitch, staggered, 2.5 mm, origin (0.5, 0), cell (42, 28) left out | 13 |
| `fe67ac10-…` | 116..126 x 66..77 | stitch, Poisson, 3 mm, seed 7, 0.8 / 0.4 mm vias, one position left out | 8 |
| `53b0940a-…` | 114..134 x 54..63 | guard for SIG, 3 mm, locked | 20 |

All vias are on GND. The two vias of the original board, at (110, 60) and
(135, 75), belong to no area.
