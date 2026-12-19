# `masked_copper_flip_*`: footprint copper with solder mask through a side flip

Two boards written by KiCad 10.0.9's own `pcbnew` Python on Windows (`python -I build.py
<dir of TP_MaskedCopper.pretty> <out>`, script below), for #1187 part 2, and from them a
library footprint and two API captures (the table). Nothing is hand-authored. The boards
keep the CRLF line ends Windows pcbnew wrote (this folder is `-text`).

| File | What it is |
|---|---|
| `masked_copper_flip_front.kicad_pcb` | 2 copper layers. `TP1` on F.Cu at 100,50 rotated -90°: `masked_copper_graphics_kicad10.kicad_mod` (its three polygons: F.Cu masked, B.Cu masked with a 0.05 mm margin, F.Cu plain) plus a masked F.Cu `fp_rect` with a 0.02 mm margin and a masked B.Cu `fp_arc`. |
| `masked_copper_flip_back.kicad_pcb` | The same board after KiCad's own `FOOTPRINT::Flip` of `TP1`: the oracle for `flip_component`. |
| `masked_copper_tp1.kicad_mod` | `TP1` of the front board as a library footprint (`export_tp1.py` below): KiCad's footprint writer, orientation and position reset. |
| `masked_copper_tp1.ipc.bin` | `TP1` as KiCad 10.0.8's API sends it (`GetItems`, one `FootprintInstance`): the oracle for `BoardGraphicShape.solder_mask`. |
| `masked_copper_tp1_back.ipc.bin` | `TP1` of the back board, captured the same way: the oracle for a back-side refresh. |

## Oracle

KiCad's flip (`PCB_SHAPE::Flip` moves the copper layer and keeps the mask flag and margin,
`pcbnew/pcb_shape.cpp`), read from the two boards:

| Graphic | front | KiCad back |
|---|---|---|
| `fp_rect` | `(layers "F.Cu" "F.Mask")`, margin 0.02 | `(layers "B.Cu" "B.Mask")`, margin 0.02 |
| `fp_arc` | `(layers "B.Cu" "B.Mask")` | `(layers "F.Cu" "F.Mask")` |
| `fp_poly` masked F.Cu | `(layers "F.Cu" "F.Mask")` | `(layers "B.Cu" "B.Mask")` |
| `fp_poly` masked B.Cu | `(layers "B.Cu" "B.Mask")`, margin 0.05 | `(layers "F.Cu" "F.Mask")`, margin 0.05 |
| `fp_poly` plain | `(layer "F.Cu")` | `(layer "B.Cu")` |

The script printed, after the flip (shape, layer, mask, own margin in nm):
`Arc F.Cu True None`, `Rect B.Cu True 20000`, `Polygon B.Cu False None`,
`Polygon B.Cu True None`, `Polygon F.Cu True 50000`.

## The capture

`masked_copper_tp1.ipc.bin` is the `Any.value` of KiCad 10.0.8's `GetItems` answer for
`TP1`, byte for byte: the front board opened in KiCad 10.0.8's PCB editor on Ubuntu 26.04
(WSL, a virtual display, the API server on), read with Copperpour's
`KiCadIpcClient::get_items_in` (`KotPcbFootprint`) and written unchanged. Its library id
has no nickname (`FootprintLoad` leaves it empty when the board is built), only the entry
`TP_MaskedCopper`; a test that needs a library gives it one. Its printable strings are
UUIDs, type names and the stock footprint's own text only.
`masked_copper_tp1_back.ipc.bin` is the same capture of
`masked_copper_flip_back.kicad_pcb` (2026-12-18), with the same kinds of strings: KiCad's
flip keeps each mask and margin and moves the copper to the other side. Each masked shape
carries `solder_mask` with `expose_copper: true`, and `solder_mask_margin` only on the
rectangle (20000 nm) and the masked B.Cu polygon (50000 nm); the plain polygon carries
none (`PCB_SHAPE::Serialize`).

Captured again with KiCad 10.0.9 on 2026-12-18, both answers are byte for byte the same
apart from one UUID in the last item (field 17), which KiCad assigns at each load and
does not keep in the board file.

SHA-256:

- tp1 capture `bfeaac809b8ff088f77e4797758b18a806ff812b8956ec8cb37d84d0bf6592b5`
- tp1 back capture `562d7d347778bceaed356218e4d0c7b82833f05dbd29ad6a23e7c9958ceae5c1`
- tp1 footprint `603226492c64fa2859b327d23a01d0141f6f5c4c1b27ba3385248b23f0e673d9`
- front `0ee18bcb1c1b5e18acf3cd456d2df4706d91ac0e0bf0bfd413b6a779bb355401`
- back `631d4b1ec386ca1827c4654943fbd024abda653a19393de291aed672b31dce63`

## `build.py`

```python
# Writes masked_copper_flip_front/back.kicad_pcb (#1187 part 2) with KiCad's own pcbnew.
# usage: python -I build.py <dir with TP_MaskedCopper .pretty> <out dir>
import sys, os, pcbnew
lib, out = sys.argv[1], sys.argv[2]
mm = pcbnew.FromMM

b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
pts = [(80, 30), (130, 30), (130, 70), (80, 70)]
for i in range(4):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetLayer(pcbnew.Edge_Cuts)
    a, c = pts[i], pts[(i + 1) % 4]
    s.SetStart(pcbnew.VECTOR2I(mm(a[0]), mm(a[1])))
    s.SetEnd(pcbnew.VECTOR2I(mm(c[0]), mm(c[1])))
    b.Add(s)

fp = pcbnew.FootprintLoad(lib, "TP_MaskedCopper")
# A masked rectangle (F.Cu, own margin) and a masked arc (B.Cu), so each
# graphic kind the flip handles has masked copper.
r = pcbnew.PCB_SHAPE(fp, pcbnew.SHAPE_T_RECTANGLE)
r.SetStart(pcbnew.VECTOR2I(mm(-1), mm(-3))); r.SetEnd(pcbnew.VECTOR2I(mm(1), mm(-2)))
r.SetLayer(pcbnew.F_Cu); r.SetWidth(mm(0.1)); r.SetHasSolderMask(True)
r.SetLocalSolderMaskMargin(mm(0.02))
fp.Add(r)
a = pcbnew.PCB_SHAPE(fp, pcbnew.SHAPE_T_ARC)
a.SetArcGeometry(pcbnew.VECTOR2I(mm(-3), mm(2)), pcbnew.VECTOR2I(mm(-2.5), mm(3)), pcbnew.VECTOR2I(mm(-2), mm(2)))
a.SetLayer(pcbnew.B_Cu); a.SetWidth(mm(0.2)); a.SetHasSolderMask(True)
fp.Add(a)
fp.SetReference("TP1")
fp.SetPosition(pcbnew.VECTOR2I(mm(100), mm(50)))
fp.SetOrientationDegrees(-90)
b.Add(fp)
pcbnew.SaveBoard(os.path.join(out, "masked_copper_flip_front.kicad_pcb"), b)

fp.Flip(fp.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
pcbnew.SaveBoard(os.path.join(out, "masked_copper_flip_back.kicad_pcb"), b)
for item in fp.GraphicalItems():
    if item.GetClass() == "PCB_SHAPE" and item.IsOnCopperLayer():
        print(item.GetShapeStr(), b.GetLayerName(item.GetLayer()), item.HasSolderMask(),
              item.GetLocalSolderMaskMargin())
```

## `export_tp1.py`

```python
# Writes TP_MaskedCopper.kicad_mod: TP1 of masked_copper_flip_front.kicad_pcb as a
# library footprint (#1187 part 2), with KiCad's own footprint writer.
# usage: python -I export_tp1.py <masked_copper_flip_front.kicad_pcb> <out .pretty dir>
# (the .pretty dir's parent must exist: CreateLibrary ends the process otherwise)
import sys, pcbnew
board = pcbnew.LoadBoard(sys.argv[1])
fp = pcbnew.FOOTPRINT(board.FindFootprintByReference("TP1"))
fp.SetOrientationDegrees(0)
fp.SetPosition(pcbnew.VECTOR2I(0, 0))
fp.SetFPID(pcbnew.LIB_ID("MultiLayer", "TP_MaskedCopper"))
io = pcbnew.PCB_IO_KICAD_SEXPR()
io.CreateLibrary(sys.argv[2])
io.FootprintSave(sys.argv[2], fp)
print(sum(1 for i in fp.GraphicalItems() if i.GetClass() == "PCB_SHAPE"
          and i.IsOnCopperLayer() and i.HasSolderMask()), "masked copper shapes")
```
