# `pin_alternates_kicad10.kicad_sch`

Minimal KiCad 10 schematic resaved with `kicad-cli sch upgrade --force` (KiCad 10.0.8)
containing one symbol `U1` (`Test:AltChip`) at `(50.8, 50.8)` with three visible pins
whose placed `(alternate …)` selections override both shown name and pin style /
electrical type:

- Pin 1: base `PA0` (`bidirectional line`) -> selected alternate `LONG_ALT_INVERTED`
  (`input inverted`). `kicad-cli sch export svg --exclude-drawing-sheet` (KiCad 10.0.8)
  plots the alternate name over `x ∈ [47.1385, 65.4023]`, `y ∈ [47.5695, 48.9605]`
  (extending ~9.6 mm past the right edge of the symbol body), the inversion circle at
  `(45.0850, 48.2600)` radius `0.6350`, and the shortened stem `44.4500 → 43.1800`.
- Pin 2: base `PA1` (`bidirectional line`) -> selected alternate `ALT_NC`
  (`no_connect line`). KiCad plots the 0.381 mm half-arm X centered at pin tip
  `(43.1800, 50.8000)`, reaching `x = 42.7228` with half the 0.1524 mm stroke.
- Pin 3: base `PA2` (`bidirectional line`) -> selected alternate `ALT_CLK`
  (`input clock`). KiCad plots the clock wedge at `(45.7200, 53.9750)` →
  `(46.9900, 53.3400)` → `(45.7200, 52.7050)`.
