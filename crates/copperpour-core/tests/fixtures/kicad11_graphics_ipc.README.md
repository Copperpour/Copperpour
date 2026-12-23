# `kicad11_graphics_*`

Two stock footprints as KiCad 11.0.0-rc1 reports them on boards KiCad 10.0.9
saved. Neither was edited: a library refresh has nothing to change (#1755).

| Capture | Placed at | What KiCad 11 reports differently from KiCad 10 |
|---|---|---|
| `kicad11_graphics_hirose_front_180_ipc.bin` | `Connector_Hirose:Hirose_DF57H-2P-1.2V_1x02_P1.2mm_Socket`, J2, 130/120 mm, F.Cu, 180° | The courtyard rectangle's corners are sorted: (127.4, 117.21) and (132.6, 122.82) mm. The library's start corner is the second |
| `kicad11_graphics_atpak_front_37_ipc.bin` | `Package_TO_SOT_SMD:ATPAK-2`, U2, 120/160 mm, F.Cu, 37° | The `${REFERENCE}` text and the `KiLib_Generator` field, saved at the footprint's origin, are 1 nm off it on both axes |

KiCad 11 keeps a footprint's children in the footprint's frame.
`PCB_SHAPE::rebakeFromTransform` rebuilds an upright rectangle from its bounding
box, which sorts the corners. `parsePCB_TEXT_effects` puts an older board's text
through three position changes, each rounded to nanometres in the footprint's
frame. At right angles that is exact.

The rounding depends on the position and angle of the footprint when the board
is loaded. The same arithmetic on a million random positions, angles and text
offsets moved a text by 0 to 3 nm on an axis, and gives the shifts KiCad 11
reported for eleven rotated stock footprints, U2 among them.

The libraries are `rule_areas_hirose_kicad10.kicad_mod` and
`issue_1001_atpak_2_kicad10.kicad_mod`, the stock files. A third case, the
oscillator at 30°, is `rule_areas_oscillator_front_30_kicad11_ipc.bin`.

## Provenance

The two footprints were on separate boards, made with KiCad 10.0.9's Python on
Linux: `NewBoard`, `SetCopperLayerCount(4)`, then per footprint `FootprintLoad`,
`SetFPID`, `SetReference`, `SetPosition`, `SetOrientationDegrees` and `Add`;
`SaveBoard`. `kicad-cli api-server` of the `kicad/kicad:11.0.0-rc1` Docker image
opened the boards on 2026-12-23, and each file is one `Any.value` of `GetItems`
for `KOT_PCB_FOOTPRINT`, written as is.

| File | SHA-256 |
|---|---|
| `kicad11_graphics_hirose_front_180_ipc.bin` | `67285a36b149c828fcb844452a545eb7dd2b69f091ab83637bba9b2c308a7b83` |
| `kicad11_graphics_atpak_front_37_ipc.bin` | `22caee2e8120056eec9ea8626b422699742166f9d3ed4493469b8ccc336e511e` |

Redaction: none needed. The printable strings are UUIDs and the stock names,
descriptions, URLs and 3D model paths.
