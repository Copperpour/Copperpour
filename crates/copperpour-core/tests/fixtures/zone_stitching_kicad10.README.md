# Two-layer board with cut-off GND pour pieces

`zone_stitching_kicad10.kicad_pcb` is the board behind the `plan_zone_stitching`
tests (`crates/copperpour-tools-pcb/src/tools/pcb_zone_stitching_tests.rs`). Its zone
fills are KiCad's own: kicad-cli filled every zone and saved the board.

## What is on it

A 50 x 30 mm outline from (100, 50) to (150, 80), two copper layers, no
`.kicad_pro` (so KiCad's Default net class and board minimums apply: clearance
0.2 mm, track 0.2 mm, via 0.6 / 0.3 mm, hole clearance and hole to hole
0.25 mm).

| Item | Where | Net |
|---|---|---|
| Zone `gnd_front` | F.Cu, the whole outline | GND |
| Zone `gnd_back` | B.Cu, x 100 to 138 | GND |
| Zone `gnd_back_small` | B.Cu, 143.5..144.5 x 64.2..65.8, solid pad connection | GND |
| Zone `vcc_front` | F.Cu, 140..150 x 72..80, priority 1 | VCC |
| J1 | through-hole pad at (135, 70), 1.7 mm, drill 1 mm | GND |
| J2 | F.Cu SMD pad at (147, 77), 1 mm square | VCC |
| U1 (B.Cu) | 0.8 mm square pads at (124.2, 62.5) and (125.8, 62.5) | GND, SIG |
| U2 (B.Cu) | 0.6 mm square pads at (144, 65) and (144, 68) | GND, SIG |
| B.Cu walls | 0.25 mm SIG tracks around 105..115 x 55..65 and 120..130 x 55..65 | SIG |
| F.Cu track | 0.25 mm from (118, 60) to (132, 60) | SIG |
| Vias | 0.6 / 0.3 mm at (110, 60) and (135, 75) | GND |

So the GND fill on B.Cu is three pieces: the outer pour (joined to F.Cu through
J1's pin and the via at (135, 75)), the piece inside the left walls (joined to
F.Cu only through the via at (110, 60)), and the piece inside the right walls,
which holds U1's GND pad and nothing that reaches F.Cu. The small zone holds
U2's GND pad and is too small for a via clear of that pad.

## Provenance

`zone_stitching_kicad10.generate.py` writes the unfilled source. The committed
board is that source after

```text
kicad-cli pcb drc --refill-zones --save-board --format json -o drc.json \
  zone_stitching_kicad10.kicad_pcb
```

run with KiCad 10.0.8 on macOS (`(generator "pcbnew")`, `(generator_version
"10.0")`, `(version 20260206)`). Nothing was edited after the save. The
generator draws random UUIDs, so a rerun differs in them only.

## Oracle: KiCad's DRC

`kicad-cli pcb drc --format json` on the committed file reports exactly two
missing GND connections, and none for the piece joined by the via at
(110, 60):

```text
unconnected_items ['PTH pad 1 [GND] of J1', "Zone 'gnd_back_small' [GND] on B.Cu, priority 0"]
unconnected_items ['PTH pad 1 [GND] of J1', "Zone 'gnd_back' [GND] on B.Cu, priority 0"]
```

The other reports are SIG items left unrouted on purpose, the dangling F.Cu
track, the uninstalled `Stitching` footprint library and J2's reference near
the edge.

`kicad_drc_agrees_before_and_after_the_plan`, an ignored test run with
`KICAD_CLI` set, checks this report with the installed kicad-cli. It then writes
the tool's plan into a copy, refills it and runs DRC again. That leaves no GND
unconnected item and no violation naming a GND item. It runs once with KiCad's
defaults and once with GND in a Power class (0.8 / 0.4 mm vias, 0.3 mm
clearance). It passes with kicad-cli 10.0.8. In both runs the tool proposes a
via inside the U1 island, and a via beside U2 with a B.Cu track to it from U2's
GND pad.
