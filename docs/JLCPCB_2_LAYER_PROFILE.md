# JLCPCB 2-layer profile

`audit_manufacturing(profile="jlcpcb_2layer")` measures the saved board against
JLCPCB's published limits for 2-layer, 1 oz boards. These are checks KiCad's DRC
does not make, or makes only when the project carries matching rules. The profile
is read-only and reads the saved `.kicad_pcb`; unsaved editor changes are not seen.
It refuses a board that does not have exactly two copper layers.

## Limits and sources

All limits come from JLCPCB's PCB capabilities page,
<https://jlcpcb.com/capabilities/pcb-capabilities>, read on 2026-11-29. The page
carries no revision date. The `limit_source` field of each check quotes the row it
uses.

| Check | Limit | Row on the page |
|---|---|---|
| `hole_overlap` | any overlap | None. The page has no rule for overlapping drills. An overlap also breaks the 0.45 mm hole spacing. |
| `hole_to_hole` | 0.45 mm; 0.2 mm between two vias | "Pad Hole-to-Hole Spacing" 0.45 mm; "Via Hole-to-Hole Spacing" 0.2 mm |
| `hole_to_edge` | 0.275 mm (derived) | None published. The figure adds the routed-edge tolerance ("±0.2 mm (regular precision)") to the "Hole Position Tolerance" (±0.075 mm). |
| `solder_mask_bridge` | 0.10 mm; 0.13 mm for black and white | "Soldermask bridge", 1 oz: 0.10 mm (green, red, yellow, blue, purple), 0.13 mm (black, white) |
| `silkscreen` | lines and text strokes 0.15 mm; text height 1.0 mm | "Minimum Line Width" 0.15 mm; "Minimum text height" 40 mil (1.0 mm) |

## What each check measures

- **Holes** are every pad drill (round or oval) and every via drill. Two holes
  with the same position and size count as one drill hit and are skipped. The web
  is the distance between the two drill outlines; a negative web is an overlap.
  An overlap of two non-plated holes is a warning, because boards with alternate
  layouts merge holes on purpose. An overlap involving a plated hole is an error.
- **Hole to edge** measures each hole against every Edge.Cuts line, arc, circle,
  rectangle and polygon on the board and in footprints. Arcs and circles are
  measured as chords within 0.5 µm. The check is unavailable when the board has no
  outline.
- **Solder-mask bridges** take, for each pair of pads on the same outer side, the
  copper gap less both pads' mask expansion. A pad's expansion is its own
  `solder_mask_margin`, else its footprint's, else the board's
  `pad_to_mask_clearance`. Circles, ovals, rectangles and rounded rectangles are
  measured exactly. Trapezoids and chamfered corners are measured as the full
  rectangle, which can only narrow a gap. Custom pads and padstacks that differ by
  layer are counted in `pads_not_measured`. Pads whose copper touches are one
  opening by design and are skipped. The bridge limit follows the mask colour in
  the board's stackup, the `solder_mask_color` argument, or green when neither is
  set; the check's `sides` field says which applied. Findings are grouped by
  footprint pair and report the narrowest bridge.
- **Silkscreen** counts lines on F.SilkS and B.SilkS narrower than 0.15 mm (filled
  shapes with no outline are skipped), and visible text with a stroke under 0.15 mm
  or a height under 1.0 mm. TrueType text has no stroke and is checked for height
  only.

## Evidence

The checks were compared with KiCad 10.0.8 on
`crates/copperpour-core/tests/fixtures/jlcpcb_profile_kicad10.kicad_pcb`. Every pad
gap and hole web that `kicad-cli pcb drc` reports under probe rules matches the
profile's measurement to within KiCad's four printed decimals; see the fixture's
README.
