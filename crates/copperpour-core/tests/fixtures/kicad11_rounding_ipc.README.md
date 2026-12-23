# `kicad11_rounding_*` and `kicad10_rounding_*`

Five captures of `Connector:Tag-Connect_TC2030-IDC-NL_2x03_P1.27mm_Vertical` from three
boards KiCad 10.0.9 saved: four as KiCad 11.0.0-rc1 reports them and one as KiCad
10.0.9 reports it. None was edited: a library refresh has nothing to change (#1811).

| Capture | KiCad | Placed at | What KiCad reports |
|---|---|---|---|
| `kicad11_rounding_tag_connect_back_22_5_ipc.bin` | 11.0.0-rc1 | T4, 160.3702/206.2963 mm, B.Cu, -22.5 degrees (placed at 22.5, then flipped top to bottom) | The unnumbered hole at library place (2.54, -1.016) mm rounds to (162.328048, 208.206978) mm on the board, while KiCad holds (162.328049, 208.206978) mm |
| `kicad11_rounding_tag_connect_back_37_ipc.bin` | 11.0.0-rc1 | T2, 120.1234/205.4321 mm, B.Cu, -37 degrees (placed at 37, then flipped) | All four rule-area corners are held 1 nm off the library in the footprint's frame, for example (1.270001, 0.635000) for (1.270000, 0.635000) |
| `kicad11_rounding_tag_connect_front_1_ipc.bin` | 11.0.0-rc1 | T1 of the second board, 52/30 mm, F.Cu, 1 degree | Pad 1, moved in the library as described below, is two roundings from its library place (KiCad 10's save, KiCad 11's load), at a place that ten roundings do not settle |
| `kicad11_rounding_tag_connect_corner_front_22_5_ipc.bin` | 11.0.0-rc1 | T1 of the third board, 50/30 mm, F.Cu, 22.5 degrees | The rule-area corner moved in the library to (1.4, -0.5) mm is held at (1.400001, -0.5) mm in the footprint's frame; rounded with the turns the wrong way round it would stay at (1.4, -0.5) mm |
| `kicad10_rounding_tag_connect_front_218_7_ipc.bin` | 10.0.9 | T5, 180.4936/206.7284 mm, F.Cu, -141.3 degrees (218.7 degrees) | Holds the rule area in board coordinates, not rounded any further |

The library is the existing `rule_areas_tag_connect_kicad10.kicad_mod`. For T1 of the
second board, its pad 1 was moved from (-1.27, 0.635) to (-1.5, 0.48) mm before the
footprint was placed. For T1 of the third board, its rule-area corner was moved from
(1.27, -0.635) to (1.4, -0.5) mm, because the stock rule area is symmetric and rounds
the same whichever way it is turned.

## Library edits in the tests

The tests in `kicad_rounding.rs` make each of these edits to the library in memory, one
at a time:

| From | To | What it changes |
|---|---|---|
| `(at -1.27 0.635)` | `(at -1.5 0.48)` | Pad 1, to its place in the library of the second board (T1) |
| `(at 2.54 -1.016)` | `(at 2.54001 -1.016)` | Unnumbered hole, 10 nm in x |
| `(at 2.54 -1.016)` | `(at 2.54 -1.01601)` | Unnumbered hole, 10 nm in y |
| `(at -1.27 0.635)` | `(at -1.27001 0.635)` | Pad 1, 10 nm in x |
| `(at -1.27 0.635)` | `(at -1.27 0.63501)` | Pad 1, 10 nm in y |
| `(xy 1.27 -0.635)` | `(xy 1.27001 -0.635)` | Rule-area corner, 10 nm in x |
| `(xy 1.27 -0.635)` | `(xy 1.27 -0.63501)` | Rule-area corner, 10 nm in y |
| `(xy -1.27 0.635)` | `(xy -1.270001 0.635)` | Rule-area corner, 1 nm in x |
| `(xy 1.27 -0.635)` | `(xy 1.4 -0.5)` | Rule-area corner, to its place in the library of the third board (T1) |

KiCad 10.0.9 writes the first eight edits exactly so: resaved with
`kicad-cli fp upgrade --force`, the unedited file and seven of those eight edited files
came back byte for byte. For `(at 2.54001 -1.016)`, KiCad only wrote the two unnumbered
holes on that side in the other order. The last edited file was not resaved; KiCad
10.0.9 loaded it to make the third board.

## Provenance

The first board was made with KiCad 10.0.9's Python on Linux: `NewBoard`,
`SetCopperLayerCount(4)`, then per footprint `FootprintLoad`, `SetFPID`, `SetReference`,
`SetPosition`, `SetOrientationDegrees`, `Add`, and `Flip` top to bottom for the back;
`SaveBoard`. On 2026-12-23, `kicad-cli api-server` of the `kicad/kicad:11.0.0-rc1`
Docker image opened it for the two KiCad 11 captures (T4 and T2), and the KiCad 10.0.9
PCB editor opened the same board for the KiCad 10 capture (T5).

The second board was also made and saved by KiCad 10.0.9, and read by headless KiCad
11.0.0-rc1 for its capture (T1).

The third board was made and saved by KiCad 10.0.9's Python from the library with the
moved corner, and read on 2026-12-23 by headless KiCad 11.0.0-rc1
(`kicad-cli api-server`) for its capture (T1). The same footprint on B.Cu held the same
corner 1 nm off too; it is not kept as a fixture.

Each file is one `Any.value` of `GetItems` for `KOT_PCB_FOOTPRINT`, written as is.

| File | SHA-256 |
|---|---|
| `kicad11_rounding_tag_connect_back_22_5_ipc.bin` | `05ab085f75ba1e41e49cfb9205f00489f51c5215a83612982c9c2f5535973acc` |
| `kicad11_rounding_tag_connect_back_37_ipc.bin` | `dee2c6f076625f21b3a53260dfa4c80013a3b36084a3ce405275e2161ffe9dd1` |
| `kicad11_rounding_tag_connect_front_1_ipc.bin` | `11daf793d4bece12e371df7860e9af215945027d9b35917a0d8ff97ec317d153` |
| `kicad11_rounding_tag_connect_corner_front_22_5_ipc.bin` | `e24ff17092623e1019fb8c7bbc7502e82e6a6ed6e7dd4ea4874196560eca1d63` |
| `kicad10_rounding_tag_connect_front_218_7_ipc.bin` | `d9bedd2cc33821a9f7d5f9685093c410a746de506b48da0c96e596fbeb1964e4` |

Redaction: none needed. Printable strings are UUIDs and stock names, descriptions, and
URLs.
