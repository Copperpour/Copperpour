# kicad_10_99_footprint_frame

KiCad 10 boards re-saved by a KiCad 10.99 development build, for the readers
that must find every item where KiCad 10 put it. Each file here was written by
KiCad itself; none was edited by hand.

What KiCad 10.99 changes in these files (board version `20261031`; the change
came in `20260616`, `FIRST_FP_AFFINE_TRANSFORM` in KiCad's
`pcb_io_kicad_sexpr.h`):

- a footprint is placed by `(transform (translate x y) (rotate r) (scale 1 1))`
  instead of `(at x y r)`;
- the outline of a zone a footprint owns, and a footprint's `(point …)`, are
  written in the footprint's frame, as its pads and `fp_*` graphics already
  were. KiCad 10 wrote them in board coordinates. The zone's
  `filled_polygon`s stay in board coordinates.

Pads, fields and `fp_*` graphics keep their numbers.

## Files

| File | Written by | From |
|---|---|---|
| `pic_programmer.kicad_pcb` | KiCad 10.99 | `../pic_programmer.kicad_pcb` (KiCad 10 demo): seven footprints with a `(point …)`, U2 at 90°, J1 at −90° |
| `mech1_rotated.kicad_pcb` | KiCad 10.99 | `../footprint_outline_kicad10/mech1_rotated.kicad_pcb`: Edge.Cuts owned by a footprint turned 30° |
| `mech1_back.kicad_pcb` | KiCad 10.99 | `../footprint_outline_kicad10/mech1_back.kicad_pcb`: the same, flipped and turned 150° |
| `zone_stitching_footprint_keepout.kicad_pcb` | KiCad 10.99 | `copperpour-core/tests/fixtures/zone_stitching_footprint_keepout_kicad10.kicad_pcb`: MK1's rule area at 0° |
| `footprint_rule_areas_kicad10.kicad_pcb` | KiCad 10.0.8 pcbnew | `footprint_rule_areas.generate.py`: a rule area in each of four footprints, at 0° and 90° on the front, at 30° and −45° flipped to the back |
| `footprint_rule_areas.kicad_pcb` | KiCad 10.99 | `footprint_rule_areas_kicad10.kicad_pcb` |

The KiCad 10.99 build is KiCad `master` at `ee23191495` (committed
2026-12-14, `kicad-cli version` 10.99.0), Linux. Each board was opened by
`kicad-cli api-server` on a scratch copy and saved with the IPC API's
`SaveDocumentAs` (the `kicad-python` client); only the `.kicad_pcb` is kept.

| File | sha256 (16) | Bytes |
|---|---|---|
| `footprint_rule_areas_kicad10.kicad_pcb` | `ca49ee3e5c95b289` | 16588 |
| `footprint_rule_areas.kicad_pcb` | `2ef9a4b526f778dc` | 16804 |
| `mech1_back.kicad_pcb` | `2da9a805ade203ff` | 8882 |
| `mech1_rotated.kicad_pcb` | `d35dbfdf9a1e9da4` | 8433 |
| `pic_programmer.kicad_pcb` | `f2d67ed49ff2f063` | 646828 |
| `zone_stitching_footprint_keepout.kicad_pcb` | `ad97cc2fee6ea5f2` | 30002 |

## Oracle

Each KiCad 10.99 file holds the same board as its source, so the source is
the oracle: a reader must find each item at the same place in both, to the
6 decimals KiCad writes. Turning the 10.99 footprint-frame outlines and
points back into board coordinates with the footprint's placement, as pads
are, gives the KiCad 10 numbers to within 1 nm on all four
`footprint_rule_areas` footprints, the back ones included, and exactly on
the others.
