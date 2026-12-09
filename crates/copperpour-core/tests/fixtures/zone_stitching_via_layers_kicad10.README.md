# `zone_stitching_via_layers_kicad10.kicad_pcb`

A 4-layer board whose GND through vias keep or remove their unconnected
layers in each of KiCad 10's ways. The `plan_zone_stitching` tests use it to
require that the saved reader gives a via copper on exactly the layers where
KiCad gives it copper (`a_kicad_saved_via_has_copper_where_kicad_flashes_it`).

## What is on it

A 50 x 20 mm outline from (0, 0) to (50, 20), layers F.Cu, In1.Cu, In2.Cu and
B.Cu, no `.kicad_pro`. One GND zone, `gnd_in1`, on In1.Cu over x 0..30. Six
GND through vias, 0.6 / 0.3 mm, at y = 10:

| Via x (mm) | Unconnected layers (pcbnew) | What KiCad saved | Also |
|---|---|---|---|
| 5 | keep all | no clause | in the zone |
| 10 | remove all | `(remove_unused_layers yes) (keep_end_layers no) (zone_layer_connections "In1.Cu")` | in the zone |
| 15 | remove all but start and end | `(remove_unused_layers yes) (keep_end_layers yes) (zone_layer_connections "In1.Cu")` | in the zone |
| 20 | start and end only | `(start_end_only yes) (zone_layer_connections)` | in the zone |
| 25 | remove all | `(remove_unused_layers yes) (keep_end_layers no) (zone_layer_connections "In1.Cu")` | in the zone; a 0.2 mm GND In2.Cu track from it to (25, 15) |
| 40 | remove all | `(remove_unused_layers yes) (keep_end_layers no) (zone_layer_connections)` | outside the zone |

## Oracle: pcbnew's `FlashLayer`

pcbnew 10.0.8 loaded the committed file, built connectivity and answered
`PCB_VIA::FlashLayer` for each via and layer (`True` = copper on that layer):

| Via x | F.Cu | In1.Cu | In2.Cu | B.Cu |
|---|---|---|---|---|
| 5 | True | True | True | True |
| 10 | False | True | False | False |
| 15 | True | True | False | True |
| 20 | True | False | False | True |
| 25 | False | True | True | False |
| 40 | False | False | False | False |

So a removed layer keeps copper where the refill listed it in
`zone_layer_connections`, or where a track of the net joins the via (x = 25,
In2.Cu); `keep_end_layers` keeps F.Cu and B.Cu; `start_end_only` keeps only
those, and the refill does not connect the zone to it on In1.Cu although the
zone covers it.

`kicad-cli pcb drc` on the committed file reports `via_dangling` for five of
the vias, a dangling In2.Cu track and an isolated `gnd_in1` fill: nothing on
the board leads anywhere, which the reader does not need.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8 on macOS |
| Script | `zone_stitching_via_layers_kicad10.generate.py`, run with KiCad's own Python: `BOARD`, `SetCopperLayerCount(4)`, the outline, the zone, and each via with `Padstack().SetUnconnectedLayerMode(...)`, then `SaveBoard` into a scratch directory |
| Then | `kicad-cli pcb drc --refill-zones --save-board --format json -o drc.json zone_stitching_via_layers_kicad10.kicad_pcb`, which filled the zone and wrote each via's `zone_layer_connections` |
| Made | 2026-12-09 |

Nothing was edited after the save. The `.kicad_pcb` alone was copied here.

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `zone_stitching_via_layers_kicad10.kicad_pcb` | `726865a20560d7e7` | 5478 |

pcbnew draws new UUIDs on each run, so a rerun differs in them only.
