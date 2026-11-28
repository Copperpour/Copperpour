# Specctra fixture with non-plated holes

`specctra_holes.kicad_pcb` and `specctra_holes.kicad_pro` are
`specctra_two_resistors.kicad_pcb` with three of KiCad's stock footprints. They
were made and saved by KiCad 10.0.8's `pcbnew` API with
`specctra_holes.generate.py`, then re-saved with
`kicad-cli pcb upgrade --force`:

| Reference | Footprint | Position | Side, rotation |
|---|---|---|---|
| `SW1` | `Button_Switch_Keyboard:SW_Cherry_MX_1.00u_PCB` | (91, 60) mm | front, 90° |
| `SW2` | `Button_Switch_Keyboard:SW_Cherry_MX_1.00u_PCB` | (119, 60) mm | back (pcbnew's `F` key), 30° |
| `H1` | `MountingHole:MountingHole_3.2mm_M3` | (122, 38) mm | back, 0° |

Each switch has three unnumbered non-plated holes: a 4 mm centre hole and two
1.7 mm locating pegs. Its two pins have no net. `H1` is one 3.2 mm hole and no
pad.

The board's minimum hole clearance is 0.3 mm and its hole-to-hole minimum is
0.4 mm (`min_hole_clearance` and `min_hole_to_hole` in the project file). Both
differ from KiCad's 0.25 mm defaults and from each other, so the oracle shows
which one KiCad's exporter uses.

To regenerate on macOS:

```text
KICAD_FOOTPRINT_DIR=/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints \
KICAD_CLI=/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli \
/Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
  specctra_holes.generate.py
```

## Oracle

`specctra_holes.native-kicad-10.dsn` was exported from the saved board by
KiCad 10.0.8's `pcbnew.ExportSpecctraDSN(board, path)`. Only the absolute
output path in the root `(pcb ...)` identifier was normalized to `board.dsn`.

KiCad writes each hole as a keep-out circle in its footprint's image, once on
`F.Cu` and once on `B.Cu`, in µm:

| Image | Hole | Drill | Keep-out diameter | Image position |
|---|---|---|---|---|
| `SW_Cherry_MX_1.00u_PCB` (SW1) and `::1` (SW2) | locating peg | 1700 | 2300 | (−7620, −5080) |
| | centre | 4000 | 4600 | (−2540, −5080) |
| | locating peg | 1700 | 2300 | (2540, −5080) |
| `MountingHole_3.2mm_M3` (H1) | hole | 3200 | 3800 | (0, 0) |

Every diameter is the drill plus twice the 0.3 mm hole clearance, not the
0.4 mm hole-to-hole minimum. The back-side SW2 has the same image positions as
the front SW1: KiCad gives a bottom footprint's image its pins' unflipped frame
and puts `back` in the placement (`place SW2 119000 -60000 back 330`).

`hole_keepouts_match_kicads_own_export_of_a_kicad_saved_board` in
`src/specctra/tests.rs` reads both this DSN and Copperpour's export of the same
board, and requires the same circles for each component. Copperpour writes each
circle once, on `signal`, which names the same layers. The manifest records the
drill.
