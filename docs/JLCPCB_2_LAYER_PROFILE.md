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
uses. The profile is a [fab capability profile](FAB_PROFILES.md),
`crates/copperpour-tools-fab/src/fab/capability/jlcpcb_2layer.toml`.

| Check | Limit | Row on the page |
|---|---|---|
| `hole_overlap` | any overlap | None. The page has no rule for overlapping drills. An overlap also breaks the 0.45 mm hole spacing. |
| `hole_to_hole` | 0.45 mm; 0.2 mm between two vias | "Pad Hole-to-Hole Spacing" 0.45 mm; "Via Hole-to-Hole Spacing" 0.2 mm |
| `hole_to_edge` | 0.275 mm (derived) | None published. The figure adds the routed-edge tolerance ("±0.2 mm (regular precision)") to the "Hole Position Tolerance" (±0.075 mm). |
| `solder_mask_bridge` | 0.10 mm; 0.13 mm for black and white | "Soldermask bridge", 1 oz: 0.10 mm (green, red, yellow, blue, purple), 0.13 mm (black, white). The page gives these as minimum *pad spacing*; see below. |
| `silkscreen` | lines and text strokes 0.15 mm; text height 1.0 mm | "Minimum Line Width" 0.15 mm; "Minimum text height" 40 mil (1.0 mm) |

## Coverage

Each check's `status` says how far to trust it:

- `ran`: everything the check covers was measured.
- `partial`: some items could not be measured. `not_measured` lists each kind, how
  many there were, and up to ten examples.
- `unavailable`: there was nothing left to measure, or no board outline.

The profile's `complete` is true only when every check `ran`. An incomplete profile
with no findings is not a pass.

The profile holds no limit for clearance, drill diameter and annular width; its
`not_measured` and the `summary` name them. The minimum track width rule is compared with
`fab_house`'s limit.

## What each check measures

- **Holes** are every pad drill (round or oval) and every via drill. Two holes
  with the same outline, plated alike, are one drill hit and are skipped. The web is
  the distance between the two drill outlines; a negative web is an overlap. An
  overlap of two non-plated holes is a warning, because boards with alternate layouts
  merge holes on purpose. An overlap involving a plated hole is an error, and so is
  one hole that is both plated and not. A via saved with no drill of its own takes its
  net class's, which is not in the board file, so it is not measured.
- **Hole to edge** measures each hole against every Edge.Cuts line, arc, circle,
  rectangle (rounded corners included), polygon and Bézier curve on the board and in
  footprints. Pads marked as castellated are meant to be cut by the edge; they are
  skipped and counted.
- **Solder-mask bridges** compare every pair of mask openings on the same outer side:
  pads, mask-only apertures, non-plated holes and untented vias. Each opening is drawn
  as KiCad 10 plots it. A pad's expansion is its own `solder_mask_margin`, else its
  footprint's, else the board's `pad_to_mask_clearance`; an aperture with no copper has
  none. Circles, ovals, rectangles, trapezoids and rounded or chamfered rectangles are
  measured. Pads that touch share one opening by design and are skipped, and so are
  two non-plated holes, which the hole checks cover.
  - JLCPCB's figure is for the spacing of the pads. The check compares it with the mask
    left between the openings, which is less by both expansions, so with a positive
    expansion it is stricter than the page. `pads_closer_than_limit` in a finding's
    `detail` says whether the pads themselves break the published figure.
  - KiCad opens any web narrower than the board's `solder_mask_min_width`. Such a pair
    is reported as having no mask between it.
  - The limit follows the `solder_mask_color` argument, which overrides the stackup on
    both sides; without it, the mask colour in the board's stackup; or green when neither
    is set or the colour has no published figure. The check's `sides` field says which
    applied.
  - Not measured: custom pads, pads and vias whose shape differs by layer, and graphics,
    text, zones and tracks that open the mask.
  - Custom rules are not applied. When the `.kicad_dru` beside the board sets
    `solder_mask_expansion`, or does not read in full, the check is `partial`. Pads are
    then still measured with their own, footprint or board expansion, so a finding may
    not hold under the rule, and a bridge the rule narrows may be missed.
  - In files saved before KiCad 9, a pad or footprint margin of 0 means it has none of its
    own, as KiCad reads them.
  - KiCad 9 enlarges a rounded rectangle's corner radius in proportion, where KiCad 10
    adds the expansion to it. Between two such corners set diagonally, KiCad 9 leaves
    slightly less mask than reported here.
- **Silkscreen** measures the lines, text strokes and text heights KiCad draws on
  F.SilkS and B.SilkS. A text with no thickness of its own is drawn with an eighth of
  its width (a fifth when bold), and never more than a quarter of its smaller size.
  The borders of text boxes count as lines. Solid shapes, hidden or empty text and
  graphics on a footprint's private layers draw no line and are skipped. TrueType text
  has no stroke and is checked for height only. Dimensions, tables, barcodes, images
  and zones are not measured.

## Arguments it refuses

`fab_house` may be omitted or `jlcpcb`; any other value contradicts the profile and is
refused. `solder_mask_color` is refused without `profile` or `profile_path`, because only
a profile reads it.

## Evidence

The checks were compared with KiCad 10.0.8 on two boards it saved, in
`crates/copperpour-core/tests/fixtures/`:

- `jlcpcb_profile_kicad10.kicad_pcb`: every pad gap and hole web that `kicad-cli pcb
  drc` reports under probe rules matches the profile's to KiCad's four decimals.
- `jlcpcb_profile_shapes_kicad10.kicad_pcb`: the mask webs match those of the Gerbers
  KiCad plots, for every pad shape and for positive and negative expansion, to 0.0045 mm
  (KiCad plots the corners an opening rounds off as chords). Pad gaps match its DRC,
  webs to curved edges match its outline polygon to 0.005 mm, and silkscreen strokes
  match the pens it plots with.

See each fixture's README.
