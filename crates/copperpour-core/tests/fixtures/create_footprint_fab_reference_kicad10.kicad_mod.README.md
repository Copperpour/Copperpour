# Back-side fabrication reference

KiCad 10.0.8 on Linux resaved this footprint for #1559. Call `create_footprint`
with these arguments and `output` pointing to `input.pretty/BackFab.kicad_mod`:

```json
{
  "name": "BackFab", "silkscreen": "none", "pin1_mark": false,
  "pads": [
    {"number": "1", "type": "smd", "shape": "rect", "x": 3, "y": -2,
     "width": 2, "height": 1, "layers": ["B.Cu", "B.Mask"]}
  ]
}
```

Run `kicad-cli fp upgrade --force -o output.pretty input.pretty`. The fixture is
`output.pretty/BackFab.kicad_mod` unchanged. Only the generator changed on resave.
KiCad kept the mirrored `${REFERENCE}` user text at (3, -2) mm, the centre of the
B.Fab rectangle, with its UUID, 1 mm size and 0.15 mm stroke.

SHA-256 of the resaved file:
`931cb1754e66b55e7b4a69a25130304eae57b041a7488d92f31688454befebaf`.
