# Two-lobe board: an edge via fence on two loops

`edge_stitching_two_lobes_kicad10.kicad_pcb` is the second board behind the
`plan_edge_stitching` tests (`crates/copperpour-tools-pcb/src/tools/pcb_edge_stitching_tests.rs`),
for a fence of more than one loop. KiCad's pcbnew wrote it.

## What is on it

The outline is a polygon of 12 Edge.Cuts lines. It has three parts:

- a large lobe, 100..140 x 50..80;
- a neck, 140..142 x 63.5..65, 1.5 mm wide;
- a small lobe, 142..145.5 x 62.75..65.75.

The board has two copper layers and no `.kicad_pro`, so KiCad's Default net class and
board minimums apply: via 0.6 / 0.3 mm, copper to edge clearance 0.5 mm. The default
inset is then 0.81 mm.

The neck is narrower than twice the inset, so the path splits into two loops:

- **Loop 0**, round the large lobe: 133.939 mm long.
- **Loop 1**, round the small lobe: 6.942 mm long. It starts at (142.808, 63.56).

The small lobe's sides beside the neck's mouth are 0.75 mm long, shorter than the
inset. Its loop's corners there are where the arcs round the mouth's corners meet its
moved top and bottom edges.

| `spacing_mm` | Loop 0 positions, step | Loop 1 positions, step |
|---|---|---|
| 5 | 27, 4.961 mm | 1, 6.942 mm |
| 7 | 19, 7.049 mm | 1, 6.942 mm |

| GND through via | Where | Case |
|---|---|---|
| (142.7, 64.25) | in the small lobe, 0.22 mm from loop 1 and 3.0 mm from loop 0 | covers loop 1's position, at spacing 5 and also at 7, where both loops are within half the spacing |
| (118, 50.81) | on loop 0's top edge, between positions 3 (115.692) and 4 (120.652) at spacing 5 | covers position 3 at spacing 5 and position 2 (114.909) at spacing 7: an existing via off its position |
| (120, 65) | the middle of the large lobe | far from both loops; the board's GND net |

At spacing 5 the tool plans 26 vias (2 existing, none shifted or dropped); at spacing
7 it plans 18.

## Provenance

| | |
|---|---|
| KiCad | 10.0.9, pcbnew Python on Windows (`C:\Program Files\KiCad\10.0\bin\python.exe`) |
| Script | `edge_stitching_two_lobes_kicad10.generate.py OUT` writes the source; then `pcbnew.LoadBoard(OUT)` and `pcbnew.SaveBoard(DIR/edge_stitching_two_lobes_kicad10.kicad_pcb, board)` into a scratch directory, and only the `.kicad_pcb` is copied here (not the default `.kicad_pro` `SaveBoard` writes), so KiCad's defaults apply |
| Made | 2026-12-17 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `edge_stitching_two_lobes_kicad10.kicad_pcb` | `3f6c99637a843f15` | 4373 |

`SaveBoard` on Windows writes CRLF line ends, as for `edge_stitching_kicad10`; the
file keeps them.

The generator draws random UUIDs, so a rerun differs in them only. With `--bare` it
writes the outline and the via at (120, 65) only. The other two vias were placed
from the tool's answer on that board.

## Oracle: KiCad's DRC

`kicad-cli pcb drc --severity-all` (10.0.9, with its own empty KiCad configuration)
reports no error on the committed file. It reports only the three vias as
`via_dangling` warnings. With the tool's plan for spacing 5 (26 vias) or spacing 7
(18 vias) written into a copy as through vias, it still reports no error, only one
`via_dangling` warning per via.

The check is sensitive: a GND via in the neck at (141, 64.25) has its centre 0.75 mm
and its copper 0.45 mm from each of the neck's edges, and DRC reports it as a
`copper_edge_clearance` error.

`kicad_drc_finds_no_error_after_the_plan`, an ignored test run with `KICAD_CLI` set,
repeats this for both boards.
