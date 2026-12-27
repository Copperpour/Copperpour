# Locked-routing Specctra fixture

`specctra_two_resistors_locked.kicad_pcb` was produced by loading
`specctra_two_resistors.kicad_pcb` through KiCad 10.0.5's `pcbnew` API, adding
one locked `PCB_TRACK` and one locked through `PCB_VIA`, and saving through
KiCad. Its matching `.native-kicad-10.dsn` file was then produced by KiCad
10.0.5's native `ExportSpecctraDSN` implementation. The matching
`.freerouting-2.3.0.ses` was produced by routing that DSN through Freerouting
2.3.0 with two passes. The native DSN's identifying `pcb` atom was normalized
from the generation-machine output path to the stable fixture filename; no
routing semantics were changed.

The `_locked_arc` pair was produced the same way with one additional locked
`PCB_ARC`. These native files are parity oracles, not runtime dependencies. The
exports prove that KiCad represents locked straight tracks and vias as
Specctra `type fix`, while lowering the locked arc to its straight start/end
chord. Copperpour's fail-closed Rust profile therefore rejects locked arcs rather
than silently approximating their geometry.

`specctra_two_resistors_locked_other_via.kicad_pcb` is the locked board with its via set to
0.7 / 0.35 mm, a size of no net class, and saved with KiCad 10.0.9's `pcbnew`. Its
`.native-kicad-10.dsn` is that KiCad's `ExportSpecctraDSN` output with only the `pcb` atom
normalized: the structure's `(via ...)` lists `"Via[0-1]_700:350_um"` beside the class's
via. The `.freerouting-2.6.0.ses` is Freerouting 2.6.0's unedited session for it (`-mp 5`),
which repeats that via in `library_out` and leaves the locked via out of the routes
([#1918](https://github.com/Copperpour/Copperpour/issues/1918)).

`specctra_two_resistors_locked_fractional_width.kicad_pcb` is the locked board with its
track set to 0.1524 mm and two locked B.Cu tracks added, and saved with KiCad 10.0.9's
`pcbnew` by `specctra_two_resistors_locked_fractional_width.generate.py`. Its
`.native-kicad-10.dsn` is that KiCad's `ExportSpecctraDSN` output with only the `pcb` atom
normalized. KiCad writes a track's width in micrometres to six figures (`%.6g`)
([#1996](https://github.com/Copperpour/Copperpour/issues/1996)):

| Locked track | Width | KiCad's `type fix` wire |
|---|---|---|
| F.Cu, (100.5, 50) to (105, 50) | 0.1524 mm | `(path F.Cu 152.4 ...)` |
| B.Cu, (105, 50) to (105, 55) | 0.15245 mm | `(path B.Cu 152.45 ...)` |
| B.Cu, (105, 50) to (110, 50) | 1.234567 mm | `(path B.Cu 1234.57 ...)` |

`specctra_two_resistors_locked_fractional_points.kicad_pcb` is the locked board with its
track's end and its via moved off the whole micrometre and a locked B.Cu track added, and
saved with KiCad 10.0.9's `pcbnew` by
`specctra_two_resistors_locked_fractional_points.generate.py`. Its
`.native-kicad-10.dsn` is that KiCad's `ExportSpecctraDSN` output with only the `pcb` atom
normalized. KiCad writes a position in micrometres to six figures (`%.6g`), so the
fraction is gone from 100 mm on
([#1998](https://github.com/Copperpour/Copperpour/issues/1998)):

| Locked item | Position | KiCad's `type fix` wiring |
|---|---|---|
| F.Cu track | (100.5, 50) to (95.1236, 50.0476) mm | `100500 -50000  95123.6 -50047.6` |
| B.Cu track | (95.1236, 50.0476) to (104.98765, 49.87654) mm | `95123.6 -50047.6  104988 -49876.5` |
| Via | (95.1236, 50.0476) mm | `95123.6 -50047.6` |
