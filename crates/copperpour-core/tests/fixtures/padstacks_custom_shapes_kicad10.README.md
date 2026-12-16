# `padstacks_custom_shapes_kicad10.kicad_mod`

The stock `Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical` with
custom-shaped copper, set through KiCad's own setters and saved by
`PCB_IO_KICAD_SEXPR().FootprintSave` (#1180). `padstack_tests.rs` places and
refreshes it, the sync's staging test reads it, and the live test
`custom_padstack_shapes_place_and_refresh_on_both_sides` places it on both
sides of a 4-layer board and refreshes it against KiCad's own flip.

| Pad | Pad stack | Custom-shaped copper |
|-----|-----------|----------------------|
| 1 | `custom`; F.Cu the stock 1.7 mm square, which every layer the script leaves alone falls back to (`PADSTACK::CopperLayer`) and KiCad writes for each | In1.Cu: 1.2 mm circle anchor, a filled `gr_poly` triangle and a filled `gr_rect` below it. B.Cu: 1.4 mm square anchor, a `gr_line`, a `gr_arc` and a filled `gr_circle` |
| 2 | `front_inner_back`; inner layers a 1.2 mm circle | front (the pad's own shape): 1.2 mm circle anchor, a filled `gr_circle` and a `gr_line`. B.Cu: 1.4 mm square anchor, a `gr_arc` |
| 3 | none | the pad's own shape: 1.5 mm square anchor, a filled `gr_rect`, a filled `gr_poly` triangle and a `gr_arc` |

Every primitive lies off the pad's X axis, so a flip that does not mirror it
shows. The pad stack layers and the pads' own shapes each hold every primitive
type Copperpour carries. KiCad writes a custom-shaped layer's
`(options (anchor …))` without the `(clearance …)` the pad's own options have.
It writes
`(thermal_bridge_angle 45)` on each square-anchored custom shape: a custom
shape's angle is 45° (`PADSTACK::DefaultThermalSpokeAngleForShape`), and the
file's default for a square anchor is 90°.

## Provenance

| | |
|---|---|
| KiCad | 10.0.8, Ubuntu 24.04 (`pcbnew` Python module) |
| Made | 2026-12-16, with the script below |

| File | SHA-256 (first 16) | Bytes |
|------|--------------------|-------|
| `padstacks_custom_shapes_kicad10.kicad_mod` | `48cde756ee233a17` | 8350 |

Redaction: none needed. The printable strings are UUIDs, the stock
description, keywords and generator, and the stock 3D model path
`${KICAD10_3DMODEL_DIR}/...`.

## Regenerating

`python3 make.py <stock>/Connector_PinHeader_2.54mm.pretty out.pretty` with
KiCad's Python, then rename `out.pretty/PinHeader_1x03_P2.54mm_Vertical.kicad_mod`.
New output differs in its UUIDs only.

```python
# KiCad 10 Python: the stock 3-pin header with custom-shaped pad stack copper (#1180).
import os, sys, pcbnew

stock = sys.argv[1]  # .../footprints/Connector_PinHeader_2.54mm.pretty
out = sys.argv[2]    # output .pretty directory
NAME = "PinHeader_1x03_P2.54mm_Vertical"
mm = pcbnew.FromMM
V = lambda x, y: pcbnew.VECTOR2I(mm(x), mm(y))

io = pcbnew.PCB_IO_KICAD_SEXPR()
fp = io.FootprintLoad(stock, NAME, True)
pads = {p.GetNumber(): p for p in fp.Pads()}

def add(pad, layer, kind, width, filled, **points):
    shape = pcbnew.PCB_SHAPE(None, kind)
    if kind == pcbnew.SHAPE_T_ARC:
        shape.SetArcGeometry(points["start"], points["mid"], points["end"])
    else:
        shape.SetStart(points["start"])
        shape.SetEnd(points["end"])
    shape.SetWidth(mm(width))
    shape.SetFilled(filled)
    shape.thisown = False
    pad.AddPrimitiveShape(layer, shape)

def poly(pad, layer, pts):
    outline = pcbnew.SHAPE_POLY_SET()
    outline.NewOutline()
    for x, y in pts:
        outline.Append(mm(x), mm(y))
    pad.AddPrimitivePoly(layer, outline, 0, True)

def custom(pad, layer, anchor, size):
    pad.SetShape(layer, pcbnew.PAD_SHAPE_CUSTOM)
    pad.SetAnchorPadShape(layer, anchor)
    pad.SetSize(layer, V(size, size))

F, In1, B = pcbnew.F_Cu, pcbnew.In1_Cu, pcbnew.B_Cu
CIRCLE, RECT = pcbnew.PAD_SHAPE_CIRCLE, pcbnew.PAD_SHAPE_RECTANGLE

# Pad 1, custom mode: F.Cu the stock 1.7 mm square, In1.Cu a 1.2 mm circle anchor
# with a filled triangle and a filled rectangle below it, B.Cu a 1.4 mm square anchor
# with a line, an arc and a filled circle.
one = pads["1"]
one.Padstack().SetMode(pcbnew.PADSTACK.MODE_CUSTOM)
custom(one, In1, CIRCLE, 1.2)
poly(one, In1, [(0, 0.3), (0.8, 1.1), (-0.4, 1.1)])
add(one, In1, pcbnew.SHAPE_T_RECTANGLE, 0, True, start=V(-0.3, 0.2), end=V(0.3, 0.9))
custom(one, B, RECT, 1.4)
add(one, B, pcbnew.SHAPE_T_SEGMENT, 0.3, False, start=V(0, 0), end=V(0.9, 0.6))
add(one, B, pcbnew.SHAPE_T_ARC, 0.2, False, start=V(0.6, 0.2), mid=V(0, 0.8), end=V(-0.6, 0.2))
add(one, B, pcbnew.SHAPE_T_CIRCLE, 0, True, start=V(0, 0.7), end=V(0.3, 0.7))

# Pad 2, front/inner/back: its own (front) shape a 1.2 mm circle anchor with a filled
# circle and a line, the inner layers a 1.2 mm circle, the back a 1.4 mm square anchor
# with an arc.
two = pads["2"]
two.Padstack().SetMode(pcbnew.PADSTACK.MODE_FRONT_INNER_BACK)
custom(two, F, CIRCLE, 1.2)
add(two, F, pcbnew.SHAPE_T_CIRCLE, 0, True, start=V(0, 0.5), end=V(0.45, 0.5))
add(two, F, pcbnew.SHAPE_T_SEGMENT, 0.3, False, start=V(0, 0), end=V(0.8, 0.5))
two.SetShape(pcbnew.PADSTACK.INNER_LAYERS, CIRCLE)
two.SetSize(pcbnew.PADSTACK.INNER_LAYERS, V(1.2, 1.2))
custom(two, B, RECT, 1.4)
add(two, B, pcbnew.SHAPE_T_ARC, 0.2, False, start=V(0.6, 0.2), mid=V(0, 0.8), end=V(-0.6, 0.2))

# Pad 3, a plain custom pad: a 1.5 mm square anchor with a filled rectangle, a
# filled triangle and an arc below it.
three = pads["3"]
custom(three, F, RECT, 1.5)
add(three, F, pcbnew.SHAPE_T_RECTANGLE, 0, True, start=V(-0.3, 0.2), end=V(0.6, 1.0))
poly(three, F, [(0, 0.4), (0.9, 1.2), (-0.5, 1.2)])
add(three, F, pcbnew.SHAPE_T_ARC, 0.2, False, start=V(0.7, 0.3), mid=V(0, 1.0), end=V(-0.7, 0.3))

os.makedirs(out, exist_ok=True)
io.FootprintSave(out, fp)
print("saved", os.path.join(out, NAME + ".kicad_mod"))
```
