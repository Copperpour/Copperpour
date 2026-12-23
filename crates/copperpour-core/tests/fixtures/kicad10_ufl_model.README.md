# `kicad10_ufl_model_*`

A stock U.FL footprint as KiCad 10.0.9 reports it, paired with its stock library file.
Neither was edited: a library refresh has nothing to change (#1812).

- `kicad10_ufl_model.kicad_mod`: stock
  `Connector_Coaxial:U.FL_Hirose_U.FL-R-SMT-1_Vertical` from the `kicad/kicad:10.0.9`
  Docker image, byte for byte. Its 3D model has `(rotate (xyz -0 -0 -0))`.
- `kicad10_ufl_model_front_90_ipc.bin`: J3 placed at 140/120 mm, F.Cu, 90 degrees.
  KiCad's IPC message carries explicit `-0.0` values on all three rotation axes.

## Library edits in the tests

`a_changed_model_is_still_planned` makes each of these edits to the stock file in memory,
one at a time:

| From | To | What it changes |
|---|---|---|
| `(xyz -0 -0 -0)` | `(xyz -0 -0 -90)` | Rotation z, to -90 degrees |
| `(xyz -0 -0 -0)` | `(xyz 0.001 -0 -0)` | Rotation x, to 0.001 degrees |
| `(xyz 0 0 0)` | `(xyz 0 0 -0.001)` | Offset z, to -0.001 mm |
| `(xyz 1 1 1)` | `(xyz 1 1.001 1)` | Scale y, to 1.001 |

KiCad 10.0.9 writes each edited file exactly so: resaved with
`kicad-cli fp upgrade --force`, the stock file and all four edited files came back byte
for byte.

## Provenance

The board was made with KiCad 10.0.9's Python on Linux: `NewBoard`,
`SetCopperLayerCount(4)`, then per footprint `FootprintLoad`, `SetFPID`, `SetReference`,
`SetPosition`, `SetOrientationDegrees` and `Add`; `SaveBoard`. KiCad 10.0.9's PCB editor
opened the board on 2026-12-23, and `kicad10_ufl_model_front_90_ipc.bin` is the
`Any.value` of J3 in `GetItems` for `KOT_PCB_FOOTPRINT`, written as is and never edited.

| File | SHA-256 |
|---|---|
| `kicad10_ufl_model.kicad_mod` | `8f227fecc7252e97f349d06841694c60e3df4c0cb58c6c59a5123f1cd631860c` |
| `kicad10_ufl_model_front_90_ipc.bin` | `0ff28d96f3c2dfbe287eabec709e60dc4b701b61350af5c387c8c5f0495cfae0` |

Redaction: none needed. The printable strings are UUIDs and the stock names,
descriptions, URLs and 3D model path.
