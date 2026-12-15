# `padstacks_*`

A footprint with front/inner/back pad stacks, written by KiCad, and four
`kiapi.board.types.FootprintInstance` messages, serialised exactly as KiCad's
IPC API sent them for that footprint placed by KiCad itself. The refresh and
placement tests in `tools/padstack_tests.rs` build the same footprint from the
library and require the pads KiCad holds (#1047). No stock footprint has a pad
stack, so the footprint is a stock one changed through KiCad's own setters.

| File | What |
|------|------|
| `padstacks_kicad10.kicad_mod` | `Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical` with every pad turned into a front/inner/back pad stack (below), saved by `PCB_IO_KICAD_SEXPR().FootprintSave` (CRLF, as written on Windows) |
| `padstacks_custom_kicad10.kicad_mod` | the same stock footprint with pad 1 in KiCad's `custom` pad stack mode (In1.Cu smaller), which `padstack_tests.rs` and the live test `custom_padstack_places_and_refreshes_on_both_sides` place and refresh (#1180) |
| `padstacks_front_0_ipc.bin` | J1, F.Cu, 0°, at 100/100 mm |
| `padstacks_front_90_ipc.bin` | J2, F.Cu, 90°, at 110/100 mm |
| `padstacks_back_0_ipc.bin` | J3, flipped to B.Cu, 0°, at 120/100 mm |
| `padstacks_back_90_ipc.bin` | J4, flipped to B.Cu, 90° before the flip (KiCad reports −90°), at 130/100 mm |

The pads of `padstacks_kicad10.kicad_mod`, set with `PAD::SetShape`, `SetSize`,
`SetOffset`, `SetDelta`, `SetRoundRectRadiusRatio`, `SetChamferRectRatio`,
`SetChamferPositions` per layer after `PADSTACK::SetMode(MODE_FRONT_INNER_BACK)`:

| Pad | Front (stock) | Inner | Back | Pad settings |
|-----|---------------|-------|------|--------------|
| 1 | rect 1.7 | circle 1.2 | roundrect 1.5, ratio 0.25, offset (0, 0.2) | none |
| 2 | circle 1.7 | circle 1.0 | chamfered rect 1.6, ratio 0.2, top left | thermal zone connection, gap 0.3, spoke width 0.35, clearance 0.25 |
| 3 | circle 1.7 | rect 1.0, offset (0.1, 0) | trapezoid 1.7×1.4, delta (0.3, 0) | none |

KiCad writes the back trapezoid with `(thermal_bridge_angle 45)` inside its
`(layer "B.Cu" …)`: `formatPadLayer` writes the layer's angle where it
differs from 90°, unless the layer is a circle, and the layer has the pad
stack's default for a trapezoid, 45°. On load, `parsePadstack` sets that angle
on the front copper, and `parsePAD` overwrites it at the end of the pad.

## What the captures show

- On the front, each pad stack is `PST_FRONT_INNER_BACK` with three copper
  layers, `F_Cu`, `In1_Cu` and `B_Cu`, in that order; pad 2 has its zone
  settings and its clearance.
- On the back, KiCad mirrored every layer (`PAD::Flip`: the offset's and the
  delta's Y negated, top and bottom chamfers swapped) and swapped the front's
  and the back's copper (`PADSTACK::FlipLayers`): J3's pad 1 has the rounded
  square with offset (0, −0.2) as its front.
- On the back, pad 2 has no clearance and an inherited zone connection. KiCad
  keeps a pad's clearance and zone settings on its front copper, and the flip
  took them to the back, where the API does not report them. Each flipped pad
  reports the pad stack's default spoke angle for its new front shape
  (`PADSTACK::DefaultThermalSpokeAngleForShape`): 90° for pads 1 and 2, 45°
  for pad 3's trapezoid, where a trapezoid loaded as a pad's own shape has the
  parser's 90°.

What KiCad assigns itself (ids, the parent, an empty net, pad-to-die values,
teardrop settings, the anchor shape and the rounding and chamfer ratios of
shapes that do not use them) is compared as the refresh compares pads
(`normalized_items`).

## Provenance

| | |
|---|---|
| KiCad | 10.0.8; the footprints and the board from its Python on Windows 11, the captures from its PCB editor in WSL (Ubuntu 26.04, KiCad 10.0.8 from the PPA) |
| Source board | a scratch 4-layer board made with pcbnew Python: `FootprintLoad` of `padstacks_kicad10.kicad_mod`'s library, `SetFPID(padstacks:PinHeader_1x03_P2.54mm_Vertical)`, `SetReference`, `SetPosition`, `SetOrientationDegrees`, `Add`, then `Flip(position, FLIP_DIRECTION_TOP_BOTTOM)` for J3 and J4, `SaveBoard` |
| Transport | the PCB editor opened the board with the API on; `GetItems` for `KOT_PCB_FOOTPRINT`, each item's `Any.value` written as is |
| Captured | 2026-12-01 |

| File | SHA-256 (first 16) | Bytes |
|---|---|---|
| `padstacks_kicad10.kicad_mod` | `7146b87b00d08524` | 5293 |
| `padstacks_custom_kicad10.kicad_mod` | `19a876e36277cd4a` | 7167 |
| `padstacks_front_0_ipc.bin` | `a84af63bd7f6fb6d` | 5067 |
| `padstacks_front_90_ipc.bin` | `451010c139bb1216` | 5148 |
| `padstacks_back_0_ipc.bin` | `656ff046e7541f35` | 5086 |
| `padstacks_back_90_ipc.bin` | `5a10c5bb8f98d32a` | 5113 |

Redaction: none needed. The printable strings are UUIDs, the stock
description, keywords and generator, the library name `padstacks` and the
stock 3D model path `${KICAD10_3DMODEL_DIR}/...`.

## Regenerating

With KiCad's Python (`bin\python.exe` on Windows), for each variant:

```python
import os, pcbnew
stock = r"C:\Program Files\KiCad\10.0\share\kicad\footprints\Connector_PinHeader_2.54mm.pretty"
NAME = "PinHeader_1x03_P2.54mm_Vertical"
io = pcbnew.PCB_IO_KICAD_SEXPR()
fp = io.FootprintLoad(stock, NAME, True)
one = [p for p in fp.Pads() if p.GetNumber() == "1"][0]
one.Padstack().SetMode(pcbnew.PADSTACK.MODE_FRONT_INNER_BACK)
one.SetShape(pcbnew.PADSTACK.INNER_LAYERS, pcbnew.PAD_SHAPE_CIRCLE)
one.SetSize(pcbnew.PADSTACK.INNER_LAYERS, pcbnew.VECTOR2I(pcbnew.FromMM(1.2), pcbnew.FromMM(1.2)))
# ... pads 1 to 3 as in the table; RECT_CHAMFER_TOP_LEFT is 1, not exported to Python
os.makedirs("padstacks.pretty", exist_ok=True)
io.FootprintSave("padstacks.pretty", fp)
```

Build the board from `padstacks.pretty` as above (`board.SetCopperLayerCount(4)`),
open it in the PCB editor with the API enabled and write `GetItems` for
footprints, one file per item's `Any.value`. New captures differ in their
UUIDs only.
