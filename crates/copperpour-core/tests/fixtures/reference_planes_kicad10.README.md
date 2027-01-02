# Six-layer board with one reference-plane case per net

`reference_planes_kicad10.kicad_pcb`, its `.kicad_pro` and
`reference_planes_stale_kicad10.kicad_pcb` are behind the `audit_reference_planes` tests
(`crates/copperpour-tools-pcb/src/tools/pcb_reference_planes_tests.rs`).

## What is on it

A 60 x 40 mm outline from (100, 50) to (160, 90) and a saved stackup. GND fills In1.Cu in
two zones, `left` up to x 129.5 and `right` from x 130.5, and In3.Cu in one; +3V3 fills
In4.Cu. The zones' clearance is 0.3 mm, a via 0.6 / 0.3 mm, a track 0.2 mm wide.

| Net | Traces | Case |
|---|---|---|
| `/CLK` | F.Cu along y 60, x 110 to 150 | crosses the split, x 129.5 to 130.5 |
| `/USB_P`, `/USB_N` | F.Cu from pads J1.1 and J1.2 to a via each, then In2.Cu | nothing but their own antipads, each partly under the other net |
| `/WIDE` | F.Cu from a via at (110, 80) to x 120 | the void `wide` reaches x 112, its own antipad x 110.6 |
| `/LANE_P`, `/LANE_N` | F.Cu at 45° from vias 0.9 mm apart | their antipads meet, and the filler leaves the neck between them bare, which reaches past both under `/LANE_P` |
| `/SLOT` | F.Cu from a via at (106, 74) to x 112 | the void `slot` reaches x 106.8, 0.2 mm past the via's antipad: less than the zone's minimum thickness of 0.25 mm |
| `/BARE` | F.Cu from a via at (116, 74) to the pad J3.1 at (122, 74) | both remove unused layers, so on In1.Cu only their holes have an antipad, radius 0.45 and 0.8 mm; the voids `at_via` and `at_pad` reach 0.1 and 0.2 mm past it, inside what the lands would take |
| `/ODD` | F.Cu along y 86 to the custom pad J4.1 at (106.5, 86) | the void `at_stroke`, x 104.1 to 108.9, goes round the pad's hole, antipad radius 0.8 mm, and its stroke, which points away from the trace |
| `/LONG` | F.Cu along y 86 to the pad J5.1 at (124, 86), 1.6 x 3.6 mm with a 1 x 3 mm slot | the void `at_slot`, x 122.3 to 125.7, goes round the pad; the antipad reaches 1.1 mm from the slot's middle line, not the 1.8 mm of its ends |
| `/BRIDGE` | F.Cu along y 73, x 126 to 134 | the zone `patch` of footprint FP1, GND and filled, bridges the split from x 128.5 to 131.5 |
| `/GRAZE` | F.Cu along y 72, x 142 to 150 | `/SLOW`'s antipad, edge at y 72.05, is under its side but not its centre line |
| `/ARC` | F.Cu, radius 7 mm about (145, 84) | the void `under_arc`, x 144 to 146 |
| `/STRIP` | In2.Cu along y 56, x 120 to 140 | the split on In1.Cu, whole copper on In3.Cu |
| `/PATCH` | F.Cu along y 66, x 132 to 142 | a ring of void, x 133 to 141, around a piece KiCad marks `(island yes)` |
| `/AUX` | In4.Cu along y 54 | In3.Cu is whole; B.Cu has no GND but a teardrop |
| `/BACK` | B.Cu along y 86 | only In4.Cu beside it, which holds no GND |
| `+3V3` | none | a zone, a line on F.Cu and a pad |

The project has the class `USB`, clearance 0.35 mm, for the pattern `/USB_[PN]`, which
matches as a regular expression only, and `Clock`, assigned to `/CLK`.

`reference_planes_stale_kicad10.kicad_pcb` is the same board filled before `/SLOW`'s via
and track are on it, so its fill has no antipad there.

## Provenance

KiCad 10.0.8 on Linux, in one directory:

```sh
python3 reference_planes_kicad10.generate.py OUTDIR
```

The script writes the source of each board and has kicad-cli save it: `pcb upgrade
--force`, then `pcb drc --refill-zones --save-board`. That fills no zone inside a
footprint, so pcbnew's `ZONE_FILLER` fills `patch` in between. For the stale board it then
adds the via and its track and has `pcb upgrade --force` save it, which does not fill.
pcbnew's settings manager saves the project. Only the three files above are kept of what
it writes. `kicad-cli pcb drc --severity-all` reports one error on the first board, the
`+3V3` line that joins no pad, and warnings: dangling track ends and vias, the island, and
the footprints' library.

## Oracle: KiCad's polygon engine

On the refilled board, pcbnew 10.0.8 subtracted the fill (islands left out) from each
track's strip, its width less 0.001 mm a side, with `SHAPE_POLY_SET.BooleanSubtract`. What
is left, as length along the tracks of every net above but `/ARC` and `/BACK`, against the
tool's `interrupted_mm` plus `own_antipad_mm`:

| Traces | Plane | KiCad | Tool |
|---|---|---|---|
| F.Cu | In1.Cu | 23.152 mm | 23.152 mm |
| In2.Cu | In1.Cu | 3.139 mm | 3.139 mm |
| In2.Cu | In3.Cu | 2.139 mm | 2.139 mm |
| In4.Cu | In3.Cu | 0 mm | 0 mm |

This checks where there is void, not how the tool splits it between findings and own
antipads: the positions in the tests do that.
