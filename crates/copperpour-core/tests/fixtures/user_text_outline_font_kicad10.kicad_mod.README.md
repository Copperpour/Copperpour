# Outline-font user text

KiCad 10.0.8 wrote this footprint. In its `pcbnew` Python API, create a
`FOOTPRINT` named `UserText_OutlineFont` and add a `PCB_TEXT` containing `L` on
`F.SilkS` at (1, 2) mm, with a 1 × 1 mm text size. Set the font with
`SetUnresolvedFontName("DejaVu Sans")` and `ResolveFont(None)`, then save with
`PCB_IO_KICAD_SEXPR().FootprintSave`. Resave that library using
`kicad-cli fp upgrade --force --output roundtrip.pretty authored.pretty`.

The fixture is the unedited output of that resave. KiCad generates the
`render_cache` polygon from the outline font. The served move test checks that
the font stays selected and the old cache is removed.
