# JLCPCB 2-layer profile fixture

`jlcpcb_profile_kicad10.kicad_pcb` was saved by KiCad 10.0.8's `pcbnew` Python
API, by `jlcpcb_profile_kicad10.generate.py`:

```sh
/Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
    jlcpcb_profile_kicad10.generate.py jlcpcb_profile_kicad10.kicad_pcb
```

A 60 x 45 mm, 2-layer board with the board's solder mask expansion set to
0.05 mm and no stackup (so no mask colour). Footprints come from KiCad's own
library. UUIDs differ on every run.

| Item | What | Built to measure |
|---|---|---|
| U1 | `QFN-60-1EP_7x7mm_P0.4mm_EP3.4x3.4mm` at (15, 15) | 0.2 mm pad gaps, so 0.10 mm mask bridges |
| U2 | the same QFN at (40, 15), turned 30 degrees | the same gaps on a turned footprint |
| H1, H2 | `MountingHole_3.2mm_M3` at (50, 35) and (52, 35) | two non-plated holes overlapping by 1.2 mm |
| H3, H4 | `MountingHole_2.2mm_M2` at (30, 38) and (32.5, 38) | a 0.3 mm hole web |
| H5 | `MountingHole_2.2mm_M2` at (58.7, 25) | a 0.2 mm web to the x = 60 edge |
| vias | 0.6 / 0.3 mm at (5, 40) and (5.45, 40) | a 0.15 mm via hole web |
| silkscreen | lines 0.12 and 0.15 mm wide; text "LOW", 0.8 mm high, 0.12 mm stroke | line width and text minima |

Every copper pad of U1 and U2 has a net of its own, so KiCad's DRC measures every
pad pair.

## Oracle

`jlcpcb_profile_kicad10.oracle-drc.json` is kicad-cli 10.0.8's DRC of the board
with `jlcpcb_profile_kicad10.oracle.kicad_dru` as its custom rules. The board and
rules were copied to `board.kicad_pcb` and `board.kicad_dru` in an empty
directory, so the report's `source` is `board.kicad_pcb`:

```sh
kicad-cli pcb drc --format json --severity-all -o drc.json board.kicad_pcb
```

The probe rules set a 1 mm pad-to-pad clearance and a 1 mm hole-to-hole minimum,
so KiCad reports the actual distance of every pad pair and hole pair closer than
1 mm: 264 pad pairs of U1 and U2 (0.2000 mm between neighbours) and three hole
pairs (H1/H2 0.0000, which is how KiCad reports an overlap; H3/H4 0.3000; the vias
0.1500). The tests compare the profile's own measurement of each pair with these.

KiCad's edge clearance rule measures copper only, so no DRC row covers the
non-plated H5. Its 0.2 mm web follows from where the generator puts it: the
centre is 1.3 mm from the edge, and the hole's radius is 1.1 mm.
