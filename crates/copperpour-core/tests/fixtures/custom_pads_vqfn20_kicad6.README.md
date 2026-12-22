# `custom_pads_vqfn20_kicad6.kicad_mod`

A KiCad 6 footprint whose eight custom pads have circle anchors and name no
`thermal_bridge_angle`. The placement test uses it for
[#1764](https://github.com/Copperpour/Copperpour/issues/1764).

## Provenance

`Package_DFN_QFN:VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm` from KiCad's stock
footprint library at tag 6.0.11, unmodified: format 20211014, `(generator pcbnew)`,
LF line endings.

<https://gitlab.com/kicad/libraries/kicad-footprints/-/blob/6.0.11/Package_DFN_QFN.pretty/VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm.kicad_mod>

SHA-256: `4f622436a27ad5a4ac09d7530a881bb04bd51f96821b3b7eaca543cbc59127ee`

## What KiCad reads

KiCad 10.0.8 on Linux, through its Python bindings:
`PCB_IO_KICAD_SEXPR().FootprintLoad(library, name, True)`, then each pad's
`GetThermalSpokeAngleDegrees()`.

| File | Custom pads (1, 5, 6, 10, 11, 15, 16, 20) | Other pads (roundrect, rect) |
|---|---|---|
| as stored, format 20211014 | 90° | 90° |
| a scratch copy with only the version changed to 20211015 | 45° | 90° |
