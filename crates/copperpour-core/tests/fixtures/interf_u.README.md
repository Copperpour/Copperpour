# PCB drawing sheet selection

`interf_u.kicad_pro` is the [KiCad 10.0.8 demo project][project], unchanged.
Its Git blob is `9051ec828a47d204418c5351eae3c66fb3cc57aa`. It selects
`pagelayout_logo.kicad_wks` in `pcbnew` but leaves the schematic setting empty.
The page-fit tests copy this project beside an existing saved board and put
the marked or unmarked worksheet under that name, or leave it missing.

The [worksheet plots](schematic_page_fit_kicad10.README.md) give the expected
custom rectangles. The bottom of [the zone board](zone_outline_kicad10.README.md)
at y = 160 mm clears the built-in title at 166.0072 mm, but crosses the custom
title at 155.0072 mm. The right edge at x = 190 mm enters it too. Both strokes
extend 0.025 mm beyond their centrelines.

To check the built-in sheet, run this from the repository root with KiCad 10.0.9:

```sh
kicad-cli pcb export svg --mode-single --layers Edge.Cuts --output mech-default.svg \
  crates/copperpour-sexp/tests/fixtures/footprint_outline_kicad10/mech1_rotated.kicad_pcb
```

In the 297.0022 by 210.0072 mm SVG, PCBNEW's first three closed paths are the
title block, outer frame and inner frame. The inner frame runs from (12, 12)
to (285.0022, 198.0072) mm. The title starts at (177.0022, 166.0072) and ends
at the same lower right corner. The [rotated board's contour box][outline]
reaches (184.523702, 177.203194), inside that title block.
The [stroked box][stroke] extends another 0.025 mm on each side.

With `RoyalBlue54L-NFC-Antenna.kicad_pcb` from the same fixtures directory,
the plot includes a horizontal Edge.Cuts segment at y = 66.5607 mm. The
saved connector places that segment at local y = 0, board y = 66.560695 mm.
The board's own graphics stop at y = 69.058195 mm.

[project]: https://github.com/KiCad/kicad-source-mirror/blob/10.0.8/demos/interf_u/interf_u.kicad_pro
[outline]: ../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/README.md
[stroke]: https://github.com/KiCad/kicad-source-mirror/blob/10.0.8/common/eda_shape.cpp#L1389
