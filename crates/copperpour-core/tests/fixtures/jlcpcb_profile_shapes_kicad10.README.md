# JLCPCB 2-layer profile: shapes and unmeasured items

Two 2-layer boards saved by KiCad 10.0.8, and KiCad's own measurements of the first.
`jlcpcb_profile_shapes_kicad10.generate.py` makes all three files:

```sh
/Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
    jlcpcb_profile_shapes_kicad10.generate.py
```

It writes each board as text, then loads and saves it with `pcbnew`. UUIDs differ on
every run.

## `jlcpcb_profile_shapes_kicad10.kicad_pcb`

100 x 80 mm with rounded corners, a black front mask, a back mask whose colour is a
custom value, and 0.03 mm of board mask expansion. Everything on it can be measured.

| Items | What they cover |
|---|---|
| M000 to M010 | pairs of pads of every shape, some turned or on the back, with a footprint mask margin of +0.05 mm |
| M100 to M110 | the same pairs with -0.04 mm |
| A1, A2, A3 | mask-only apertures whose footprint margin KiCad ignores; a non-plated hole beside a pad; an untented via beside a pad |
| L1 to L4 | webs of 0.129 and 0.131 mm on the black front, 0.099 and 0.101 mm on the back |
| H1/H2, H3/H4 | one slot and one round hole drilled twice, from footprints half a turn apart |
| H5, H6 | one hole both plated and not; two plated holes that cross |
| H7, H8 and four vias | webs of 0.449 and 0.451 mm, and of 0.199 and 0.201 mm |
| E1 to E5 | holes near a rounded corner, a polygon's arc, a Bezier curve and a circle (exactly 0.275 mm away), and a slot near the circle |
| E6 | a castellated pad on the edge |
| S01 to S12 | silkscreen: automatic, bold, clamped and stroke-font text, text boxes with and without a border, empty, private and hidden items, a solid shape, and sizes either side of each limit |

## `jlcpcb_profile_shapes_kicad10.oracle.json`

| Key | Source |
|---|---|
| `mask_webs` | distances between the openings in the F.Mask and B.Mask Gerbers of `kicad-cli pcb export gerbers`, under 0.5 mm |
| `pad_gaps` | `kicad-cli pcb drc` with `jlcpcb_profile_kicad10.oracle.kicad_dru` as the custom rules |
| `edge_webs` | distances to the polygons of `BOARD::GetBoardPolygonOutlines` |
| `silkscreen_pens_mm` | the apertures that draw strokes in the F.Silkscreen Gerber, by footprint |

KiCad turns curves into chords in the Gerbers' enlarged openings and in the outline
polygon, up to 0.004 and 0.005 mm inside the true curve.

## `jlcpcb_profile_unmeasured_kicad10.kicad_pcb`

One of each item the profile cannot measure: two custom pads, a pad whose shape
differs by layer, two vias saved with `(drill 0)`, a polygon on F.Mask, and a
dimension on F.SilkS. The profile must report every one and must not be complete.
