# closed_board_footprint_zones

Boards for the closed-file moves, turns, placements (#1754) and flips (#1763), written by
KiCad 10.0.9's `pcbnew` with `generate.py`:

    python3 -I generate.py <KiCad footprint library folder> <new out folder>

| File | What it is |
|---|---|
| `before.kicad_pcb` | Footprints that own a rule area (`J1`, `J2`, `Y1`), a filled copper zone whose outline has an arc (`R1`, `R2`) or a `(point …)` (`S1` to `S3`), turned by -45° to 90°, `J2` and `S2` on the back |
| `after.kicad_pcb` | `before.kicad_pcb`, loaded again, with `FOOTPRINT::SetPosition` and `FOOTPRINT::SetOrientation` on each footprint; `R2` keeps its placement |
| `placed.kicad_pcb` | The library footprints added to an empty board on `F.Cu`, at 90°, 30°, -45° and 0° |
| `flipped.kicad_pcb` | `S1` to `S3` of `before.kicad_pcb`, loaded again, with `FOOTPRINT::Flip` (top/bottom) about their own position; the other footprints are removed |
| `library/*.kicad_mod` | The stock footprints of KiCad 10.0.9 (Windows, CRLF) that `J*`, `Y1` and `S*` are made from, unchanged |

`R1` and `R2` come from a small footprint in `generate.py`: "Fill All Zones"
fills no zone a footprint owns, so its fill is given by hand, and KiCad writes
it to the boards.

KiCad 10 writes the outlines, fills and points in board coordinates.
`after.kicad_pcb`, `placed.kicad_pcb` and `flipped.kicad_pcb` are the oracle for
where they belong.

| File | sha256 (16) |
|---|---|
| `after.kicad_pcb` | `9f82aae12f674007` |
| `before.kicad_pcb` | `9d901b9a711646cf` |
| `flipped.kicad_pcb` | `251ef3aaecd9ec79` |
| `placed.kicad_pcb` | `d5c1f5edc466d7f0` |
| `library/Oscillator_SMD_SeikoEpson_TG2520SMN-xxx-xxxxxx-4Pin_2.5x2.0mm.kicad_mod` | `112eda5243b05515` |
| `library/SW_DIP_SPSTx01_Slide_Copal_CHS-01A_W5.08mm_P1.27mm_JPin.kicad_mod` | `d5862892b36a3a73` |
| `library/Tag-Connect_TC2030-IDC-NL_2x03_P1.27mm_Vertical.kicad_mod` | `179156b6af7a42f4` |
