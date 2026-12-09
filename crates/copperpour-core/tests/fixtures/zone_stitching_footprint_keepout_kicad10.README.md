# `zone_stitching_footprint_keepout_kicad10.kicad_pcb`

The `zone_stitching_kicad10` board (see its README) with one stock footprint
placed over U1's island: a rule area that keeps vias out, owned by a
footprint, not drawn on the board. The `plan_zone_stitching` tests use it to
require that the proposed via stays out of a footprint's rule area.

## What is on it

Everything on `zone_stitching_kicad10.kicad_pcb`, unchanged, and:

| Item | Where | What |
|---|---|---|
| MK1, `Symbol:LayerMarker_2_3.81x2.54mm_TextH1mm_P1.27mm` | (123.73, 60.6) mm, 0°, F.Cu | its rule area on `*.Cu`: tracks, vias, pads and copper pour not allowed |

pcbnew wrote the rule area's outline in board coordinates, 122.46..126.27 x
58.06..60.6 mm, on `F.Cu` and `B.Cu`, inside the footprint:

```text
(xy 122.46 58.06) (xy 126.27 58.06) (xy 126.27 60.6) (xy 122.46 60.6)
```

Without MK1, the U1 island's proposed via sits inside that area, just above
the F.Cu SIG track at y = 60.

The zone fills are the source board's, byte for byte: placing a footprint
does not refill zones, so a board is in this state between placing MK1 and
the next refill. After a refill KiCad would also leave copper out of the area
(`copperpour not_allowed`), and the keep-out would be hidden behind that
hole in the fill.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8, pcbnew Python on macOS |
| Script | `zone_stitching_footprint_keepout_kicad10.generate.py`: `LoadBoard` of `zone_stitching_kicad10.kicad_pcb`, `FootprintLoad` of the stock file `rule_areas_layer_marker_kicad10.kicad_mod`, `SetFPID`, `SetReference`, `SetPosition`, `SetOrientationDegrees`, `Add`, `SaveBoard` into a scratch directory, then copies only the `.kicad_pcb` here, so the default `.kicad_pro` that `SaveBoard` writes is not kept and KiCad's defaults apply as on the source board |
| Made | 2026-12-06 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `zone_stitching_footprint_keepout_kicad10.kicad_pcb` | `1e2069d0f884d4bc` | 29705 |

pcbnew draws a new UUID for the footprint on each run, so a rerun differs in
that only.
