# Footprint copper graphics with solder mask

`masked_copper_graphics_kicad10.kicad_mod` is KiCad 10.0.8's stock
`TestPoint:TestPoint_Pad_2.0x2.0mm` with three filled polygons added and saved by KiCad's
own footprint writer (#1187):

- F.Cu with the shape's "Solder mask" on, which KiCad writes as `(layers "F.Cu" "F.Mask")`
  (uuid `cb862730-…`);
- B.Cu with solder mask and a 0.05 mm local margin, `(layers "B.Cu" "B.Mask")
  (solder_mask_margin 0.05)` (uuid `7fee30f4-…`);
- plain F.Cu, `(layer "F.Cu")` (uuid `f1a0f21b-…`).

## Provenance

Written 2026-12-04 on Windows with KiCad 10.0.8's Python
(`C:\Program Files\KiCad\10.0\bin\python.exe`):

```python
import pcbnew
io = pcbnew.PCB_IO_KICAD_SEXPR()
fp = io.FootprintLoad(r"<KiCad>\share\kicad\footprints\TestPoint.pretty",
                      "TestPoint_Pad_2.0x2.0mm", True)
fp.SetFPID(pcbnew.LIB_ID("MultiLayer", "TP_MaskedCopper"))

def poly(layer, pts, mask, margin=None):
    s = pcbnew.PCB_SHAPE(fp, pcbnew.SHAPE_T_POLY)
    s.SetPolyPoints([pcbnew.VECTOR2I(pcbnew.FromMM(x), pcbnew.FromMM(y)) for x, y in pts])
    s.SetLayer(layer); s.SetFilled(True); s.SetWidth(0); s.SetHasSolderMask(mask)
    if margin is not None:
        s.SetLocalSolderMaskMargin(pcbnew.FromMM(margin))
    fp.Add(s)

poly(pcbnew.F_Cu, [(2, -1), (4, -1), (4, 1), (2, 1)], True)
poly(pcbnew.B_Cu, [(-4, -1), (-2, -1), (-2, 1), (-4, 1)], True, 0.05)
poly(pcbnew.F_Cu, [(-1, 2), (1, 2), (1, 3), (-1, 3)], False)
io.FootprintSave(r"<out>\MultiLayer.pretty", fp)
```

The file is `MultiLayer.pretty/TP_MaskedCopper.kicad_mod` as KiCad wrote it (CRLF), renamed.
`PCB_SHAPE::GetLayerSet` adds the mask layer when the flag is set, and
`PCB_IO_KICAD_SEXPR::format( const PCB_SHAPE* )` writes `(layers …)` when that set has more
than one layer.

SHA-256: `5c48683d55f4a65626e8a5bae45b48d9a50110683a59672c29f128174288e156`
