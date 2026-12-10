# Board polygon closing point fixtures for KiCad 10

`board_polygon_closing_kicad10.kicad_pcb` is an empty two-layer board with one board-level
filled polygon (`gr_poly`) on F.SilkS: a triangle whose fourth point repeats its first.
pcbnew 10.0.8's Python drew and saved it; the script is below. KiCad's file parser keeps
all four points when it loads the board (`PCB_IO_KICAD_SEXPR_PARSER::parsePCB_SHAPE`).

The `*.ipc.bin` files are KiCad's answers to its IPC API, byte for byte, with that board
open in the PCB Editor. They show what issue #1362 is about: KiCad sends the triangle with
`closed` set and all four points, and a polygon sent back that way loses its fourth point
(`UnpackPolyLine` calls `SetClosed`, whose `mergeFirstLastPointIfNeeded` drops it), as a
footprint's polygon does (`polygon_closing_kicad10/README.md`, #1326).

## What the board holds

| Item | UUID | What it is |
|---|---|---|
| Triangle | `ac7cd94c-9bf5-4cc8-a6e9-e584330ce48d` | filled `gr_poly` on F.SilkS, width 0.12 mm: (100, 100), (101, 100), (100.5, 99), (100, 100) mm |

The board has no footprints, tracks, vias, arcs, zones or nets.

## The captures

| File | Message | Request |
|------|---------|---------|
| `shapes.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_SHAPE` |
| `footprints.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT` |
| `tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE` |
| `vias.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA` |
| `arcs.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_ARC` |
| `enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |
| `presence.ipc.bin` | `PadstackPresenceResponse` | `CheckPadstackPresenceOnLayers`: no items, on F.Cu and B.Cu |
| `pad_polygons_F_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: no pads, on F.Cu |
| `pad_polygons_B_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: no pads, on B.Cu |

Each `GetItems` asks for one type. Each file is the reply's `Any.value`, written by a
throwaway Rust test that sent these requests through `copperpour_ipc`'s client and was not
kept. The requests without items have empty replies (0 bytes), and the four empty
`GetItems` replies are 2 bytes each; the transform tests' KiCad double replays them as
they are.

The captures were taken on 2026-12-10 with KiCad 10.0.8 on Linux (Ubuntu 26.04 in WSL 2,
KiCad's PPA), the PCB Editor's IPC API enabled. Nothing was rebuilt, edited or removed
after capture. The messages hold the triangle's KIID, layer and geometry, and protobuf
type URLs; no board path, username or hostname. The triangle's `parent`,
`71f12311-cbf9-4d1f-b7de-524ae12b76f7`, is the board's own KIID, which KiCad gave the
board when it opened it and which the board file does not hold.

## What KiCad does with the triangle

The same board, opened in KiCad 10.0.8, had the triangle moved by (1.25, -2.5) mm with
`transform_pcb_items` and was then saved. This run is not part of the tests:

| Build | Outcome | Saved triangle |
|---|---|---|
| `main` at `ba19e6c4` | `uncertain` | 3 points |
| this change | `complete` | 4 points, the fourth repeating the first |

## The script

Run with KiCad 10.0.8's Python. Appending the points one by one to a new outline of a
`SHAPE_POLY_SET` keeps all four: `SHAPE_LINE_CHAIN::Append` skips only a point equal to
the one before it. (An open chain added with `AddOutline` is saved with three.)

```python
import os, sys
import pcbnew

project = sys.argv[1]
os.makedirs(project, exist_ok=True)
with open(os.path.join(project, "poly.kicad_pro"), "w", newline="\n") as f:
    f.write('{\n  "meta": { "filename": "poly.kicad_pro", "version": 3 }\n}\n')
board = pcbnew.BOARD()
board.SetCopperLayerCount(2)
polygon = pcbnew.SHAPE_POLY_SET()
polygon.NewOutline()
for x, y in ((100.0, 100.0), (101.0, 100.0), (100.5, 99.0), (100.0, 100.0)):
    polygon.Append(pcbnew.FromMM(x), pcbnew.FromMM(y))
shape = pcbnew.PCB_SHAPE(board)
shape.SetShape(pcbnew.SHAPE_T_POLY)
shape.SetPolyShape(polygon)
shape.SetFilled(True)
shape.SetWidth(pcbnew.FromMM(0.12))
shape.SetLayer(pcbnew.F_SilkS)
board.Add(shape)
pcbnew.SaveBoard(os.path.join(project, "poly.kicad_pcb"), board)
```

The saved `poly.kicad_pcb` is `board_polygon_closing_kicad10.kicad_pcb`, renamed and
otherwise unchanged.
