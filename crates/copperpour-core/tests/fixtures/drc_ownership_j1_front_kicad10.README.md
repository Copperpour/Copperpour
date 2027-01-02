# `drc_ownership_j1_front_kicad10.svg`

KiCad 10.0.8's plot of the front of `drc_ownership_j1.kicad_pcb`, with the arguments
`render_board_png` gives `kicad-cli`, so its rasterizing can be tested on real output:

```text
kicad-cli pcb export svg --output drc_ownership_j1_front_kicad10.svg --mode-single \
  --layers F.Cu,F.Mask,F.SilkS,Edge.Cuts --exclude-drawing-sheet --page-size-mode 1 \
  --theme _builtin_default drc_ownership_j1.kicad_pcb
```

The `<title>`'s export timestamp is removed; everything else is as KiCad wrote it.

Its millimetres are the board's: the outline runs from `(120, 56.5)` to `(160, 100)`, a
silkscreen line from `(125, 60)` to `(135, 60)`, and J1's four pads sit around
`(140, 93.375)`, its reference beside them.
