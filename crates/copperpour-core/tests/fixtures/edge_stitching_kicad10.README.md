# Four-layer board with obstacles on its edge's via fence

`edge_stitching_kicad10.kicad_pcb` is the board behind the `plan_edge_stitching`
tests (`crates/copperpour-tools-pcb/src/tools/pcb_edge_stitching_tests.rs`). KiCad's
pcbnew wrote it.

## What is on it

A 60 x 40 mm outline from (100, 50) to (160, 90) in Edge.Cuts lines and arcs: the
corners rounded by 3 mm, a 10 x 6 mm notch in the bottom edge (125..135 x 84..90). A
slot, 100.4..101.4 x 66..74, is cut out across the left edge's path. Four copper
layers, no `.kicad_pro`, so KiCad's Default net class and board minimums apply: via
0.6 / 0.3 mm, clearance 0.2 mm, hole clearance and hole to hole 0.25 mm, copper to
edge clearance 0.5 mm. The default inset is then 0.81 mm (0.5 + the via radius 0.3,
rounded up to 0.01 mm), and with `spacing_mm` 5 the path is one loop of 201.06 mm
with 40 positions 5.027 mm apart, the first at (103.01, 50.81).

Each item sits on one of those positions, so each is one case:

| Item | Where | Position | Case |
|---|---|---|---|
| GND via, through | (103, 50.81) | 0 | `existing` |
| J1, THT pad 1.7 mm, drill 1 mm | (118.09, 51.9) | 3 | `shifted` 0.8 mm, blocked by pad J1.1 (GND) |
| GND via, blind F.Cu - In1.Cu | (128.14, 50.81) | 5 | not `existing` (not through); `shifted` 0.8 mm, blocked by the via |
| J2, SMD pad 1 x 1 mm | (138.196, 51.3) | 7 | `shifted` 1.0 mm, blocked by pad J2.1 (VCC) |
| SIG track, 0.25 mm, F.Cu | (148.25, 60) to (148.25, 50.7) | 9 | `shifted` 0.7 mm, blocked by the track |
| J3, SMD pad 1 x 8 mm | (158.5, 65.943) | 14 | `dropped`, blocked by pad J3.1 (VCC); a gap of 10.053 mm |
| GND via, through | (159.19, 81) | 17 | `existing` |
| Rule area `no_vias` (vias not allowed), all copper | 108..122 x 84..92 | 29, 30 | `dropped`, blocked by the rule area; a gap of 15.08 mm |
| The slot | 100.4..101.4 x 66..74 | 35, 36 | 35 `shifted` 0.2 mm off the slot's edge; 36 `dropped`, in the cut-out; a gap of 10.253 mm |
| GND via, through | (130, 70) | | far from the path; the board's GND net |

## Provenance

| | |
|---|---|
| KiCad | 10.0.9, pcbnew Python on Windows (`C:\Program Files\KiCad\10.0\bin\python.exe`) |
| Script | `edge_stitching_kicad10.generate.py OUT` writes the source; then `pcbnew.LoadBoard(OUT)` and `pcbnew.SaveBoard(DIR/edge_stitching_kicad10.kicad_pcb, board)` into a scratch directory, and only the `.kicad_pcb` is copied here (not the default `.kicad_pro` `SaveBoard` writes), so KiCad's defaults apply |
| Made | 2026-12-17 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `edge_stitching_kicad10.kicad_pcb` | `3bc532eb83e43716` | 9067 |

`SaveBoard` on Windows writes CRLF line ends; the file keeps KiCad's bytes as saved
(the fixtures folder is `-text` in `.gitattributes`), so the tool's reader sees CRLF.
The tests that edit the board's text first turn a copy into LF line ends.

The generator draws random UUIDs, so a rerun differs in them only. With `--bare` it
writes the outline, the slot and the via at (130, 70) only; the positions above were
read from the tool's answer on that board.

## Oracle: KiCad's DRC

`kicad-cli pcb drc --severity-all` (10.0.9) on the committed file reports no error,
only warnings: the dangling vias and SIG track, and the footprints' library
(`lib_footprint_issues`, no `Fence` library installed). With the tool's 34 vias for
`spacing_mm` 5 written into a copy as through vias, it still reports no error: 38
dangling vias (the 34 and the four on the board) and the same other warnings.

The check is sensitive: in the same copy, a GND via 0.1 mm from J2's pad is a
`clearance` error, and one 0.79 mm from the top edge a `copper_edge_clearance` error.
A GND via placed *on* J2's pad is no check of DRC: KiCad gives a via sitting on a pad
the pad's net when it loads the file (DRC reports it as `Via [VCC]`), so there is no
short to report.

`kicad_drc_finds_no_error_after_the_plan`, an ignored test run with `KICAD_CLI` set,
repeats this.
