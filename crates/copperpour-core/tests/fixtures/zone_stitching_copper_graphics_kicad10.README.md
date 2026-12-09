# `zone_stitching_copper_graphics_kicad10.kicad_pcb`

The `zone_stitching_kicad10` board (see its README) with copper graphics and
text added by pcbnew, then refilled by kicad-cli. The `plan_zone_stitching`
tests use it to require that the saved reader reads copper shapes as copper
and counts copper text, and that a fallback track keeps clear of another
net's copper shape.

## What is on it

Everything on `zone_stitching_kicad10.kicad_pcb`, with its fills refilled, and:

| Item | Where | Net | What it tests |
|---|---|---|---|
| `gr_poly`, filled, stroke 0 | B.Cu: a 0.1 mm wide path from x 143.85..144.15, y 64.35..64.45, around U2's GND pad, to U2's SIG pad at (144, 68) | SIG | an area and its outline; it lies across the B.Cu track planned on the source board from U2's GND pad to a via at (144, 64.2) |
| `gr_rect`, unfilled, stroke 0.1 | F.Cu, (101, 51) to (102, 52) | GND | an outline of the net's own |
| `gr_curve` (Bézier), stroke 0.1 | F.Cu, (102, 77) to (105, 77) | none | a copper shape that does not read |
| `gr_line`, stroke 0.1 | F.SilkS | none | not copper |
| `gr_text "LOGO"` | F.Cu, (140, 53) | | copper text |
| `gr_text "silk"` | F.SilkS, (140, 56) | | not copper |
| LG1, `Stitching:Copper_Logo` | (110, 75), 90° | | a filled `fp_poly` of no net on F.Cu, (0, 0), (1, 0), (1, 1) in its frame, which pcbnew places at (110, 75), (110, 74), (111, 74); `fp_text user "G"` on B.Cu; its reference on B.Cu, shown; its value on F.Cu, hidden |

Copper that touches no pad takes, in KiCad, the net of the copper it lies in
or comes to touch: a netless or SIG square over U2's GND pad was saved as GND.
So the SIG polygon is tied to U2's SIG pad, which keeps it SIG copper, as a
real SIG shape would be.

## Oracle: KiCad's DRC

`kicad-cli pcb drc` on the committed file reports the source board's two GND
unconnected items (the U1 and U2 islands) and no violation naming GND or the
polygon. The polygon is named only in a SIG unconnected item, to the F.Cu SIG
track: SIG is left unrouted on purpose. The other reports are the source
board's (J2's reference near the edge, the uninstalled `Stitching` library)
and LG1's B.Cu text not mirrored.

`kicad_drc_agrees_before_and_after_the_plan` (ignored, run with `KICAD_CLI`)
plans on this board, writes the plan into a copy, refills it and runs DRC: no
GND unconnected item and no violation naming GND. With the saved reader's
copper shapes turned off (the planner of `59374632`), the same run reports:

```text
shorting_items: Track [GND] on B.Cu, length 0.8000 mm / Polygon [SIG] on B.Cu
shorting_items: Via [GND] on F.Cu - B.Cu / Polygon [SIG] on B.Cu
```

## Provenance

| | |
|---|---|
| KiCad | 10.0.8 on macOS |
| Script | `zone_stitching_copper_graphics_kicad10.generate.py`, run with KiCad's own Python: `LoadBoard` of `zone_stitching_kicad10.kicad_pcb`, `PCB_SHAPE`, `PCB_TEXT` and `FOOTPRINT` items, `SaveBoard` into a scratch directory, then copies only the `.kicad_pcb` here |
| Then | `kicad-cli pcb drc --refill-zones --save-board --format json -o drc.json zone_stitching_copper_graphics_kicad10.kicad_pcb` |
| Made | 2026-12-09 |

Nothing was edited after the save.

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `zone_stitching_copper_graphics_kicad10.kicad_pcb` | `01e2da728025842e` | 42208 |

pcbnew draws new UUIDs on each run, so a rerun differs in them only.
