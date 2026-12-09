# Polygon closing point fixtures for KiCad 10

`polygon_closing_kicad10.kicad_pcb` is a board built by pcbnew 10.0.8's Python and saved
by pcbnew; the script is below. It holds KiCad's stock footprint
`Sensor_Current:LEM_LA25-NP` twice. That footprint's filled silkscreen triangle
(`fp_poly`) repeats its first point as its last point, so each copy holds a polygon with
four points of which the fourth equals the first.

The `*.ipc.bin` files are KiCad's answers to its IPC API, byte for byte, with that board
open in the PCB Editor. They show what issue #1326 is about: KiCad sends each triangle
with `closed` set and all four points, and a polygon sent back that way loses its fourth
point (`UnpackPolyLine` calls `SetClosed`, whose `mergeFirstLastPointIfNeeded` drops it).

## What the board holds

Positions are in millimetres. Each UUID is the `(uuid "...")` of the item in
`polygon_closing_kicad10.kicad_pcb`.

| Item | UUID | What it is |
|---|---|---|
| `D1` | `00119a19-4627-4d61-a0fd-a512a2ba9c71` | `Sensor_Current:LEM_LA25-NP` at (100, 100), front |
| D1 triangle | `e59e226d-9d72-42b4-be6f-3919484de3e8` | filled `fp_poly` on F.SilkS: (-3.18, -7.52), (-3.18, -8), (-3.66, -7.52), (-3.18, -7.52) |
| `D2` | `74d90033-96df-44f0-8fd7-149325d5be94` | `Sensor_Current:LEM_LA25-NP` at (150, 100), flipped to the back |
| D2 triangle | `0cd7cbc8-7124-45d7-8d61-35442012a46e` | filled `fp_poly` on B.SilkS: (-3.18, 7.52), (-3.18, 8), (-3.66, 7.52), (-3.18, 7.52) |

The triangle points are relative to the footprint, as the file holds them. The board has
two copper layers, no tracks, vias, arcs or zones, and no nets. Its footprints equal their
library footprint, so KiCad's DRC reports no `lib_footprint_mismatch` on it.

## The captures

| File | Message | Request |
|------|---------|---------|
| `footprints.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_FOOTPRINT` |
| `tracks.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_TRACE` |
| `vias.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_VIA` |
| `arcs.ipc.bin` | `GetItemsResponse` | `GetItems` `KOT_PCB_ARC` |
| `enabled_layers.ipc.bin` | `BoardEnabledLayersResponse` | `GetBoardEnabledLayers` |
| `presence.ipc.bin` | `PadstackPresenceResponse` | `CheckPadstackPresenceOnLayers`: the 26 pads, on F.Cu and B.Cu |
| `pad_polygons_F_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: the 26 pads, on F.Cu |
| `pad_polygons_B_Cu.ipc.bin` | `PadShapeAsPolygonResponse` | `GetPadShapeAsPolygon`: the 26 pads, on B.Cu |
| `footprint_boxes.ipc.bin` | `GetBoundingBoxResponse` | `GetBoundingBox`: the 2 footprints, `BBM_ITEM_ONLY` |

Each `GetItems` asks for one type. The other requests name their items in UUID order and
their layers F.Cu then B.Cu. Each file is the reply's `Any.value`, written by a throwaway
Rust test that sent these requests through `copperpour_ipc`'s client and was not kept.

Every KIID in the captures is a `(uuid "...")` of the board but one. The `parent` of both
footprints is `9bd5f336-06b3-4db6-b28a-00adb7a5a79d`, the board's own KIID, which KiCad
gave the board when it opened it and which the board file does not hold.

The captures were taken with KiCad 10.0.8 on Linux (Ubuntu 26.04, KiCad's PPA), the PCB
Editor's IPC API enabled. Nothing was rebuilt, edited or removed after capture. The
messages hold the footprint's strings (library name, references, value, field names, pad
numbers), protobuf type URLs and KIIDs. They hold no board path, username or hostname.

## What KiCad does with the triangles

The same board, opened in KiCad 10.0.8 on Linux, was moved live by hand, D1 with
`transform_pcb_items` and D2 with `move_component`, then saved and checked with `kicad-cli
pcb drc`. This run is not part of the tests:

| Build | Outcome of D1's move | Saved triangle points | DRC `lib_footprint_mismatch` |
|---|---|---|---|
| `main` at `7514ae5a` | `uncertain` | 3 on each | D1 and D2 |
| this change, `b829ebec` | `complete` | 4 on each | none |

The other DRC findings (`invalid_outline`, `text_height`) are the bare board's own and
appear on both. The tests here check what Copperpour sends, which those saved counts
follow from.

## The script

Run with KiCad 10.0.8's Python. `LEM_LA25-NP.kicad_mod` is the stock file from KiCad 10's
`Sensor_Current.pretty`; the script copies it into a project library beside the board, so
a KiCad without the stock libraries can open it.

```python
import os, shutil, sys
import pcbnew

stock, project = sys.argv[1:3]
library = os.path.join(project, "Sensor_Current.pretty")
os.makedirs(library, exist_ok=True)
shutil.copyfile(stock, os.path.join(library, "LEM_LA25-NP.kicad_mod"))
with open(os.path.join(project, "fp-lib-table"), "w", newline="\n") as f:
    f.write('(fp_lib_table\n\t(version 7)\n\t(lib (name "Sensor_Current")(type "KiCad")'
            '(uri "${KIPRJMOD}/Sensor_Current.pretty")(options "")(descr ""))\n)\n')
with open(os.path.join(project, "poly.kicad_pro"), "w", newline="\n") as f:
    f.write('{\n  "meta": { "filename": "poly.kicad_pro", "version": 3 }\n}\n')

board = pcbnew.BOARD()
board.SetCopperLayerCount(2)
io = pcbnew.PCB_IO_KICAD_SEXPR()
for reference, x, back in (("D1", 100, False), ("D2", 150, True)):
    footprint = io.FootprintLoad(library, "LEM_LA25-NP")
    footprint.SetFPID(pcbnew.LIB_ID("Sensor_Current", "LEM_LA25-NP"))
    footprint.SetReference(reference)
    footprint.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(100)))
    board.Add(footprint)
    if back:
        footprint.Flip(footprint.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
pcbnew.SaveBoard(os.path.join(project, "poly.kicad_pcb"), board)
```

The saved `poly.kicad_pcb` is `polygon_closing_kicad10.kicad_pcb`, renamed and otherwise
unchanged.
