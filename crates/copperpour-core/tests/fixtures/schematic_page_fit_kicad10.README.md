# Drawing-area fixtures for schematic page fit

These sheets back the proposed read-only check for content outside a schematic's drawing
frame or inside its title block. Except for the pin shapes, DNP and annotations sheets,
described in their own sections, each `schematic_page_fit_*_kicad10.kicad_sch` sheet was drawn by
tool calls, not by hand (`create_schematic`, `add_schematic_text`, `add_wire`,
`add_schematic_component`, `add_schematic_net_label`, `add_no_connect`), then resaved with
`kicad-cli sch upgrade --force` (KiCad 10.0.8), so each carries `(generator "eeschema")`
and `(version 20260306)`. The resave kept every item, UUID, coordinate and property; it
added KiCad's default fields, R1's pin UUIDs and wrote R1's instance under the project
name `""`, as a save without a project does. KiCad 10.0.8's `kicad-cli sch export svg`
plotted each sheet with default settings, and the plotted drawing is the same before and
after the resave. The expected values for those four sheets come from those plots,
not from any code under test. The two `.kicad_wks` files are not schematics. They are
minimal edits of KiCad's default drawing sheet description, written by hand in KiCad's
own format, because `kicad-cli` has no command that writes or resaves a drawing sheet.
KiCad 10.0.8 loads and plots both.

How the numbers were read from the SVG:

- The drawing sheet is the stroked `#840000` group. Its first three closed paths are the
  title block, the outer frame and the inner frame, in that order. Coordinates are path
  centrelines.
- A note's ink is the extent of its `<g class="stroked-text">` paths plus half the plotted
  stroke width (0.1524 mm) on each side.
- KiCad rounds the page to whole mils before it plots, so A4 is 297.0022 × 210.0072 mm and
  A3 is 419.989 × 297.0022 mm. The right and bottom edges move by that rounding.

## `schematic_page_fit_portrait_kicad10.kicad_sch`

A4 portrait, built-in drawing sheet. The outer frame centreline is `(10, 10)` to
`(200.0072, 287.0022)` mm. The inner frame spans `(12, 12)` to `(198.0072, 285.0022)`, and
the title block spans `(90.0072, 253.0022)` to `(198.0072, 285.0022)`.

The ink of `Past the left frame` starts at x = 11.3263 mm, 0.6737 mm left of the inner
frame. `Into the title block` spans `(95.3263, 273.2403)` to `(113.3189, 274.6627)`,
wholly in the title block. `Left of the title block` is at the same height and ends at x =
46.1008, clear of it. `Inside the frame` is clear of both.

## `schematic_page_fit_a3_landscape_kicad10.kicad_sch`

A3 landscape, built-in drawing sheet. The inner frame spans `(12, 12)` to
`(407.989, 285.0022)`, and the title block spans `(299.989, 253.0022)` to
`(407.989, 285.0022)`.

- `Past the right frame` ends at x = 414.8308, 6.8418 mm past the inner frame.
- `Into the title block` spans `(305.3263, 273.2403)` to `(323.3189, 274.6627)`.
- `Left of the title block` ends at x = 299.4808, 0.508 mm short of the title block at the
  same height. It must not be reported.
- The wire at y = 265.43 runs from x = 250.19 to 320.04, into the title block. The wire at
  y = 257.81 stops at x = 298.45, 1.539 mm short of it, and must not be reported.
- The vertical wire at x = 49.53 runs down to y = 289.56. Wires are checked at their
  centreline, so it is 4.5578 mm past the inner frame; its plotted ink reaches 289.6362.

## `schematic_page_fit_custom_sheet_kicad10.kicad_sch`, `page_fit_custom_*.kicad_wks`

A4 landscape. On the built-in sheet all three notes are clear: `Between the frames` starts
at x = 14.3263, and `Custom title block only` spans `(140.2659, 158.2403)` to
`(162.7335, 160.0861)`, left of the built-in title block at x = 177.0022.

`page_fit_custom_marked.kicad_wks` is a minimal drawing sheet in KiCad's own format with
15 mm margins, the default's repeated frame rectangle, and a rectangle from 150 × 40 mm to
2 × 2 mm in from the bottom-right corner (148 × 38 mm), marked
`rect around the title block`, as in KiCad's default sheet. Its inner frame is `(17, 17)`
to `(280.0022, 193.0072)` and its title block `(132.0022, 155.0072)` to
`(280.0022, 193.0072)`. Against it, `Between the frames` overflows the left frame by
2.6737 mm and `Custom title block only` is inside the title block.
`page_fit_custom_unmarked.kicad_wks` is the same sheet without that comment, so the title
block cannot be identified. No `.kicad_pro` is committed: a test that needs the custom
sheet writes a project file naming it, bare or as `${KIPRJMOD}/…`. To plot it directly:

```text
kicad-cli sch export svg --drawing-sheet page_fit_custom_marked.kicad_wks schematic_page_fit_custom_sheet_kicad10.kicad_sch
```

## `schematic_page_fit_coverage_kicad10.kicad_sch`

A4 landscape with `Device:R` as R1, a wire, the local label `SIG_A` and a no-connect.
Everything KiCad plots outside the drawing sheet lies within `(100.8333, 76.881)` to
`(106.7959, 93.3958)`, inside the frame and clear of the title block, so a check that
measures every item should report that the sheet fits.

## Cases built by tool calls

For the [#814 review], Paulius built these cases by tool calls on `3ef4032b`, plotted
them with `kicad-cli sch export svg --exclude-drawing-sheet` using KiCad 10.0.8, and
compared the plotted ink with the JSON from `check_schematic_page_fit`. Distances are in
millimetres.

| Case | KiCad ink edge | Tool result |
| --- | --- | --- |
| no-connect at (12.5, 30.48) | x 11.8142 | left 0.1858 |
| sheet `Controller` at y 12.7 | y 10.5553 | top 1.444549 |
| bus entry at x 12.05 | x 11.9738 | left 0.0262 |
| rectangle / polyline | x 10.0838 / y 10.0838 | left 1.9162 / top 1.9162 |
| junction, `junction_size_choice: 5` | x 11.7856 | left 0.2144 |
| hierarchical label `ALIAS`, rotation 180 | x 6.1644 | left 5.835535 |
| global label at x 15.24, rotation 180 | outline −0.1025 | left 12.101902 |
| `Device:C` at x 13.97 | x 11.684 | left 0.316 |
| `Device:R` at (180.34, 170.18) | enters the title block | intrusion `true`, body listed as unmeasured |
| circle r 2.5 by the title-block corner | bounding box reaches it, ink does not | no finding, `fits: true` |

[#814 review]: https://github.com/Copperpour/Copperpour/pull/814#pullrequestreview-6075032806

## Inverted output on a 74LS00

Copy [the gate fixture](wire_end_junctions_kicad10.README.md) and its child sheet
to an empty directory. Plot `wire_end_junctions_kicad10.kicad_sch` with KiCad 10.0.9
using `kicad-cli sch export svg --exclude-drawing-sheet`. U1 pin 3 has an unfilled
circle centred at `(194.945, 101.6)` with radius 0.635 and stroke width 0.1524 mm.
The stem runs from `(195.58, 101.6)` to `(198.12, 101.6)`, leaving the centre empty.
The sheet fits.

For each row, use `move_region` on a fresh copy with `include: all`, `(x1, y1)` =
`(180, 90)` and `(x2, y2)` = `(200, 115)`. Only U1 moves. Plot again and compare
the ink with the title block's top left corner at `(177.0022, 166.0072)` and the
right frame at x = 285.0022. All distances are in millimetres.

| dx, dy | SVG measurement | Expected result |
| --- | --- | --- |
| −18.49, 64 | Circle centre `(176.455, 165.6)` is 0.6821 from the corner, inside the outer radius of 0.7112. | Only the circle's stroke enters the title block. |
| −18.58, 64 | Centre `(176.365, 165.6)` is 0.7562 from the corner. | The bounding box overlaps but the ink clears it. |
| 87.63, 0 | The stem ends at x = 285.75. Its round cap reaches 285.8262. | Right overflow 0.824. |

## `schematic_page_fit_pin_shapes_kicad10.kicad_sch`

A4 landscape with five placements of one symbol whose nine pins each have a length of
3.81 mm: one passive pin for each graphic style other than `line`, and a `line` pin of
electrical type `no_connect`. The symbol was made with `create_symbol`, placed with
`add_schematic_component` and resaved with `kicad-cli sch upgrade --force` (KiCad 10.0.9).
U1 to U4 are rotated 0°, 90°, 180° and 270°, and U5 is mirrored about x.

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet`. Each
stroke is 0.1524 mm wide. These are the centreline strokes of U1's pins relative to the
pin tip, with the body to the right and y down, in millimetres:

| Pin | Stem ends at x | Decoration |
| --- | --- | --- |
| `inverted` | 2.54 | circle at (3.175, 0), radius 0.635 |
| `clock` | 3.81 | (3.81, 0.635) to (5.08, 0) to (3.81, −0.635) |
| `inverted_clock` | 2.54 | the `inverted` circle and the `clock` wedge |
| `input_low` | 3.81 | (2.54, 0) to (2.54, −1.27) to (3.81, 0) |
| `clock_low` | 3.81 | the `clock` wedge and the `input_low` slope |
| `output_low` | 3.81 | (3.81, −1.27) to (2.54, 0) |
| `edge_clock_high` | 2.54 | (3.81, 0.635) to (2.54, 0) to (3.81, −0.635) |
| `non_logic` | 3.81 | X centred on (3.81, 0), ±0.635 |
| `no_connect` type | 3.81 | X centred on the tip, ±0.381 |

The strokes turn with the pin in U2 to U4, except the `input_low`, `clock_low` and
`output_low` slopes: KiCad plots them above every horizontal pin (U1, U3, U5) and left of
every vertical one (U2, U4). U5's strokes are the same as U1's, not mirrored.

The sheet fits. Moving U1 by dx = −32.26 puts its no-connect pin's tip at x = 12.19, so
only the X crosses the left frame at x = 12, by 0.2672 mm with its stroke.

## Library-symbol graphic text

Plotted with KiCad 10.0.8 using `kicad-cli sch export svg --exclude-drawing-sheet` on a
symbol containing `(text "ABCdg" (at 2.54 1.27 A) (effects (font (size 1.27 1.27)) …))`
across all 432 combinations of `A ∈ {0, 900, 1800, 2700}`, all 9 horizontal/vertical
justifications, and all 12 symbol transforms (0°/90°/180°/270° × none/`mirror x`/`mirror
y`). KiCad stores library-symbol graphic text rotation in tenths of a degree and plots
every non-zero quarter-turn (`900`, `1800`, `2700`) identically to vertical `90°`,
keeping vertical justification upright under pure rotations and mirroring it under
reflections:

| `A` | Justify | Symbol transform | KiCad SVG relative bbox `(dx0, dx1, dy0, dy1)` (mm) |
| --- | --- | --- | --- |
| `0` | `top` | `180°` | `(-2.8424, +2.6609, +0.0524, +1.7458)` |
| `0` | `top` | `90° + mirror y` | `(+0.0524, +1.7458, -2.6610, +2.8423)` |
| `900` | `top` | `90° + mirror x` | `(-2.8424, +2.6609, -1.4335, +0.2599)` |
| `1800` | `left` | `0°` | `(-0.6905, +1.0029, -5.7245, -0.2212)` |
| `2700` | `right` | `0°` | `(-0.6905, +1.0029, +0.4025, +5.9058)` |
| `2700` | `left bottom` | `270° + mirror y` | `(-5.9059, -0.4026, +0.0524, +1.7458)` |

## `schematic_page_fit_dnp_kicad10.kicad_sch`

A4 landscape with stock KiCad symbols, placed with `add_schematic_component`, marked
do-not-populate with `batch_edit_schematic_components` and resaved with
`kicad-cli sch upgrade --force` (KiCad 10.0.9). KiCad draws an X over each one, in a
0.4572 mm line with round ends.

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet`. One
stroke of the X joins these two corners and the other joins the opposite two. All
distances are in millimetres.

| Symbol | Placement | X centreline corners |
| --- | --- | --- |
| R1 `Device:R` | 0° | (49.1998, 47.2185) to (52.4002, 54.3815) |
| R2 `Device:R` | 90° | (72.6185, 49.3827) to (79.7815, 52.2173) |
| L1 `Device:L` | 0° | (101.1047, 47.2693) to (102.7276, 54.3307) |
| D1 `Device:LED` | 0° | (120.7515, 48.9001) to (130.0735, 53.5889) |
| Q1 `2N7002` | 0° | (148.1073, 46.3549) to (158.7247, 55.2451) |
| Q2 `2N7002` | 90° | (173.3549, 44.4753) to (182.2451, 55.0927) |
| J1 `Conn_01x04` | 0° | (46.9645, 96.9315) to (54.6355, 108.8085) |
| J2 `Conn_01x04` | mirrored about y | (72.3645, 96.9315) to (80.0355, 108.8085) |
| U1 `LM358` unit 1 | 0° | (94.7165, 95.8901) to (108.4835, 107.3099) |
| U1 unit 2 | 0° | (120.1165, 95.8901) to (133.8835, 107.3099) |
| U1 unit 3, pins only | 0° | (148.6027, 95.2753) to (151.1173, 107.9247) |

The sheet fits. Each row below moves only R1, with `move_region` on a fresh copy. The
left frame is at x = 12 and the title block's corner at (177.0022, 166.0072).

| dx, dy | SVG measurement | Expected result |
| --- | --- | --- |
| −37.3, 0 | The X starts at x = 11.8998 and its round end reaches 11.6712. | Left overflow 0.3288. |
| 124.5, 111.8 | The X ends at (176.9002, 166.1815), 0.1020 from the title block. | Only the X enters the title block. |
| 124.3998, 111.4185 | The X ends at (176.8, 165.8), 0.2895 from the corner. | The bounding box overlaps but the ink clears it. |

Editing the embedded `Device:R` in a copy shows what KiCad counts towards R1's X:

| Edit | X centreline corners |
| --- | --- |
| an extra rectangle, ±5 mm, line width 0 | (45.8, 45.8) to (55.8, 55.8) |
| the same rectangle marked `private` | unchanged |
| an unfilled arc, (−3, −6) through (0, −5) to (3, −6), line width 0 | (47.3428, 47.2185) to (54.2572, 57.7145) |
| the same arc filled, which counts its centre at (0, −10) | (47.3428, 47.2185) to (54.2572, 61.7145) |
| both pins of type `no_connect`, or both `free` | (49.3141, 47.4471) to (52.2859, 54.1529) |
| both pins hidden | (49.657, 48.133) to (51.943, 53.467) |
| an extra text `ABCDEFGH` at the centre | (45.3633, 47.2185) to (56.2368, 54.3815) |

## Project label ratios

A project sets how far a label's text sits from its wire or flag (`text_offset_ratio`)
and from a global label's outline (`label_size_ratio`), both times the text height. For
each row, copy [the label fixture](text_overlap_kicad10.README.md) to an empty directory
with a project of the same name holding only `schematic.meta.version` and these two
`schematic.drawing` settings. Plot with KiCad 10.0.9 using
`kicad-cli sch export svg --exclude-drawing-sheet`. All distances are in millimetres.

At version 1, text offset 0.3 and label size 0.6, the ink includes half the 0.1524 mm
stroke and the outline is its centreline:

| Label | Text ink | Outline |
| --- | --- | --- |
| `XO` | (61.1654, 48.7505) to (63.4344, 50.1729) | |
| `N_UP` | (201.1505, 134.8669) to (202.6939, 139.3736) | |
| `N_DOWN` | (213.8505, 140.0264) to (215.3939, 147.2545) | |
| `G_IN` | (27.3804, 164.4241) to (31.1613, 165.9675) | (25.4, 163.5439) to (32.8754, 166.6561) |
| `G_OUT` | (50.1241, 158.4163) to (51.6675, 164.0720) | (49.2439, 155.9313) to (52.3561, 165.1) |
| `G_BIDI` | (81.2638, 164.4241) to (86.8590, 165.9675) | (78.2133, 163.5439) to (88.9, 166.6561) |
| `G_TRI` | (100.9241, 167.1409) to (102.4675, 171.8289) | (100.0439, 165.1) to (103.1561, 174.8795) |
| `G_PASS` | (115.3279, 164.4241) to (122.0117, 165.9675) | (114.3, 163.5439) to (123.2207, 166.6561) |
| `H_IN` | (151.6333, 159.3416) to (153.1767, 163.1226) | |
| `H_OUT` | (170.3482, 164.3333) to (176.0040, 165.8767) | |
| `H_BIDI` | (189.7333, 167.0774) to (191.2767, 172.6727) | |
| `H_PASS` | (205.1773, 164.3333) to (211.8612, 165.8767) | |

The plotted distances show which ratios KiCad uses. Version 0 had one ratio for both, so
KiCad copies the text offset over the label size:

| Version | Saved text offset | Saved label size | Used text offset | Used label size |
| --- | --- | --- | --- | --- |
| 1 | 0.3 | 0.6 | 0.3 | 0.6 |
| 1 | 0.3 | none | 0.3 | 0.375 |
| 1 | 2.0 | 0.0 | 2.0 | 0.0 |
| 1 | 2.5 | −0.1 | 0.15 | 0.375 |
| 0 | 0.3 | none | 0.3 | 0.3 |
| 0 | 0.3 | 0.6 | 0.3 | 0.3 |
| 0 | none | 0.6 | 0.15 | 0.6 |
| 0 | 2.5 | 0.6 | 0.15 | 0.375 |
| none | 0.3 | 0.6 | 0.3 | 0.6 |
| none | 0.3 | none | 0.3 | 0.375 |

On the coverage sheet, add the global label `ALIAS` at (21.59, 30.48), rotated 180°, and
the local label `TOP` at (50.8, 13.97). The sheet fits at the default ratios. The frame
starts at 12 on both axes:

| Version, text offset, label size | `ALIAS` outline ink from x | `TOP` ink from y | Expected overflow |
| --- | --- | --- | --- |
| 1, 0.8, 1.0 | 11.6677 | 11.2855 | left 0.3323, top 0.7145 |
| 0, 1.0, none | 11.6677 | 11.0315 | left 0.3323, top 0.9685 |

The text offset also spaces pin names and numbers from their pins. On a copy of
[the do-not-populate fixture](#schematic_page_fit_dnp_kicad10kicad_sch), move U1 unit 3
with `move_region`, `include: all`, (146, 92) to (153, 111), dx = −135.9. Its leftmost
ink is the stroke of its pin numbers. Plotted as above with KiCad 10.0.9:

| Version, text offset | Pin number ink from x | Expected result |
| --- | --- | --- |
| 1, 0.15 | 12.0343 | The sheet fits. |
| 1, 0.3 | 11.9581 | Left overflow 0.0419. |

### Drawing sizes KiCad rejects

KiCad replaces a saved size outside its range with the default. Copy the sheet to an
empty directory with a version 1 project of the same name holding only the setting, then
plot as above with KiCad 10.0.9.

`default_line_thickness` on the coverage sheet, default 6 mil, read from the no-connect's
stroke:

| Saved | Plotted stroke (mm) |
| --- | --- |
| 3, 4.998, −6, `"8"` | 0.1524, the same plot as 6 |
| 4.999, 5 | 0.127 |
| 8 | 0.2032 |
| 1000, 1000.001 | 25.4 |
| 1000.003, 1001 | 0.1524, the same plot as 6 |

`pin_symbol_size` on the pin shapes sheet, default 25 mil:

| Saved | Plot |
| --- | --- |
| −1, 1000.003, 1001 | the same as 25 |
| 5, 30, 1000 | each different from 25 |
| 0 | the same as 25; different once the pin numbers are 2.54 mm |

KiCad accepts 0 and sizes the decorations as half the pin number text instead, which for
the sheet's 1.27 mm numbers is 25 mil. For the 2.54 mm plots, set the size of all nine
pin numbers in the sheet's `lib_symbols`; the `inverted` circle's radius is then 1.27 for
0 and 0.635 for 25 and −1.

### Overlaps at the project's ratios

`check_schematic_overlaps` and `check_placement` use the same ratios. On a fresh copy of
the do-not-populate fixture, add these with the tools, then plot as above with KiCad
10.0.9 and a version 1 project:

- global labels `STACK_A` at (20.32, 30.48) and `STACK_B` at (20.32, 33.02)
- local labels `NET` at (78.105, 108.585) and `LBL` at (20.32, 60.96)
- a wire from (43.18, 96.52) to (48.26, 96.52)
- the text `NOTE` at (22.86, 58.5)

Text is ink; outlines are centrelines, to which the reported box adds half the 0.1524 mm
stroke. J1 and J2 rows are those connectors' pin numbers.

| Item | Default ratios (0.15, 0.375) | Text offset 2.0, label size 1.0 |
| --- | --- | --- |
| `STACK_A` outline, y | 29.2096 to 31.7504 | 28.4159 to 32.5441 |
| `STACK_B` outline, y | 31.7496 to 34.2904 | 30.9559 to 35.0841 |
| J1 number 1, y (wire at 96.52) | 97.1947 to 98.6171 | 96.0771 to 97.4995 |
| `NET`, y | 106.7260 to 108.1484 | 104.3765 to 105.7989 |
| J2 number 4, y | 104.754 to 106.237 | 103.637 to 105.120 |
| `LBL`, y | 59.1010 to 60.5234 | 56.7515 to 58.1739 |
| `NOTE`, y | 56.7403 to 58.1627 | 56.7403 to 58.1627 |

At the defaults the outlines only touch, within KiCad's rounding, and nothing else meets.
At the other ratios each pair overlaps.

## `schematic_page_fit_small_pins_kicad10.kicad_sch`

A4 landscape with three custom symbols made with `create_symbol`, placed with
`add_schematic_component` and resaved with `kicad-cli sch upgrade --force` (KiCad 10.0.9).
`SmallPins:Inside` (U1 at 0°, U2 at 90°) draws its pin names inside the body,
`SmallPins:Outside` (U3) sets `(pin_names (offset 0))`, and `SmallPins:Edge` (U4) has one
0.5 mm pin whose number is wider than the pin. No tool sets a pin's text size or a
symbol's pin name offset, so both were edited in the library file, which
`kicad-cli sym upgrade --force` resaved before the symbols were placed.

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet`. Every
stroke is 0.1524 mm wide, and the ink includes half of it on each side. All distances are
in millimetres.

| Symbol | Pin text | Size | Ink |
| --- | --- | --- | --- |
| U1 | name `G` | 0.3 | (46.8171, 48.0145) to (47.1552, 48.4669) |
| U1 | number `1` | 0.3 | (44.2881, 47.4834) to (44.6119, 47.9358) |
| U1 | name `H` | 0.6 | (46.9028, 52.9333) to (47.3981, 53.6857) |
| U1 | number `2` | 0.6 | (44.1738, 52.2267) to (44.6976, 52.9791) |
| U1 | name `K` | 0.3 | (50.5545, 54.4447) to (51.0069, 54.7685) |
| U1 | number `3` | 0.3 | (50.0234, 56.9880) to (50.4758, 57.3261) |
| U2 | name `G` | 0.3 | (98.8145, 54.4447) to (99.2669, 54.7828) |
| U2 | number `1` | 0.3 | (98.2834, 56.9880) to (98.7358, 57.3118) |
| U2 | name `H` | 0.6 | (103.7333, 54.2018) to (104.4857, 54.6971) |
| U2 | number `2` | 0.6 | (103.0267, 56.9023) to (103.7791, 57.4261) |
| U2 | name `K` | 0.3 | (105.2590, 50.5545) to (105.5828, 51.0069) |
| U2 | number `3` | 0.3 | (107.7738, 50.0234) to (108.1119, 50.4758) |
| U3 | name `L` | 0.3 | (44.3238, 100.8234) to (44.6190, 101.2758) |
| U3 | number `4` | 0.3 | (44.2881, 101.8714) to (44.6262, 102.3380) |
| U3 | name `M` | 0.3 | (50.0234, 107.7737) to (50.4758, 108.1261) |
| U3 | number `5` | 0.3 | (51.0856, 107.7880) to (51.5380, 108.1118) |
| U4 | number `6789` | 0.3 | (95.6795, 100.8234) to (96.8604, 101.2758) |

KiCad plots pin text at the project's line thickness, however small the text. The symbol
fields on the same sheet, 1.27 mm high, stop at a quarter of their size:

| `default_line_thickness` | Pin text stroke | Field stroke |
| --- | --- | --- |
| 6 mil | 0.1524 | 0.1524 |
| 12 mil | 0.3048 | 0.3048 |
| 20 mil | 0.508 | 0.3175 |

The sheet fits. Moving U4 by dx = −83.6995 puts its pin's tip at x = 12.3205, so only the
number crosses the left frame at x = 12. It starts at x = 11.98, or at 11.9038 with a
12 mil line, where its ink on the unmoved sheet starts at x = 95.6033.

## `schematic_page_fit_stacked_pins_kicad10.kicad_sch`

A4 landscape with three custom symbols (`StackedPins:StackedPins`, `StackedPins:Out`
and `StackedPins:Small`) built with `create_symbol`, placed with `add_schematic_component` and resaved with
`kicad-cli sch upgrade --force` (KiCad 10.0.9). `StackedPins` has five pins at the
default `pin_names` offset (1.016 mm): four horizontal (`[1-3]` range only, inline on a
3.81 mm pin; `[1,2]` fitting inline along a 6.35 mm pin; `[1,3,5-7]` wrapping into three
lines on a 3.81 mm pin; `[A1,B2]` wrapping into two lines on a 2.54 mm pin) and one
local-vertical (`[10,20,30]` at angle 90° on a 2.54 mm pin). U1 to U4 are rotated 0°,
90°, 180° and 270°, U5 is mirrored about x and U6 is mirrored about y. `Out` sets
`(pin_names (offset 0))` with pin name `G` and number `[1,2,3]` on a 2.54 mm pin, placed
at 0° (U7), 90° (U8) and 180° (U9) so both name and number sit outside the body.
`Small` (U10) has two 0.5 mm pins, `[1,2]` with 0.3 mm text and `[3,4]` with 0.35 mm
text. No tool sets a pin's text size, so those two sizes were edited in the library file,
which `kicad-cli sym upgrade --force` then resaved before U10 was placed.

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet`. Each
stroke is 0.1524 mm wide; the ink bounds below include half that stroke on every side.
KiCad wraps a comma-separated stacked pin number when its text box is wider than both the
pin length and 1.27 mm (50 mil), stacks lines at `1.3 × size`, places the nearest line at `offset + 0.65 × size`
from the pin stem, and draws two four-segment braces at `±(max_box_width / 2 + size / 3)`
stepping outward by `size / 6` twice from `first_center - 2/3 × size` to `last_center`.
When the pin name is inside the body, the stacked block follows the symbol transform's
local normal; when both name and number are outside, it sits below horizontal pins and
right of vertical pins.

| Symbol | Pin | Layout | Ink bounds (mm) |
| --- | --- | --- | --- |
| U1 (0°) | `[1-3]` | inline | (43.7992, 38.6538) to (48.9107, 40.6205) |
| U1 (0°) | `[1,2]` | inline | (43.0130, 46.2738) to (47.1569, 48.2405) |
| U1 (0°) | `[1,3,5-7]` | stacked | (43.3253, 50.4741) to (49.3847, 55.3546) |
| U1 (0°) | `[A1,B2]` | stacked | (44.7163, 62.2851) to (49.2637, 65.5146) |
| U1 (0°) | `[10,20,30]` | stacked | (45.3941, 67.6065) to (50.2746, 72.0935) |
| U2 (90°) | `[1-3]` | inline | (38.6538, 128.8892) to (40.6205, 134.0007) |
| U2 (90°) | `[1,2]` | inline | (46.2738, 130.6430) to (48.2405, 134.7869) |
| U2 (90°) | `[1,3,5-7]` | stacked | (50.4741, 128.4153) to (55.3546, 134.4747) |
| U2 (90°) | `[A1,B2]` | stacked | (62.2851, 128.5363) to (65.5146, 133.0837) |
| U2 (90°) | `[10,20,30]` | stacked | (67.6065, 127.2583) to (72.0935, 132.1388) |
| U3 (180°) | `[1-3]` | inline | (103.4892, 58.9738) to (108.6007, 60.9405) |
| U3 (180°) | `[1,2]` | inline | (105.2430, 51.3538) to (109.3869, 53.3205) |
| U3 (180°) | `[1,3,5-7]` | stacked | (103.0153, 45.9783) to (109.0747, 50.8588) |
| U3 (180°) | `[A1,B2]` | stacked | (103.1363, 35.8183) to (107.6837, 39.0478) |
| U3 (180°) | `[10,20,30]` | stacked | (101.8583, 29.5065) to (106.7388, 33.9935) |
| U4 (270°) | `[1-3]` | inline | (135.1738, 119.9992) to (137.1405, 125.1107) |
| U4 (270°) | `[1,2]` | inline | (127.5538, 119.2130) to (129.5205, 123.3569) |
| U4 (270°) | `[1,3,5-7]` | stacked | (122.1783, 119.5253) to (127.0588, 125.5847) |
| U4 (270°) | `[A1,B2]` | stacked | (112.0183, 120.9163) to (115.2478, 125.4637) |
| U4 (270°) | `[10,20,30]` | stacked | (105.7065, 121.5941) to (110.1935, 126.4746) |
| U5 (mirror x) | `[1-3]` | inline | (145.3992, 58.9738) to (150.5107, 60.9405) |
| U5 (mirror x) | `[1,2]` | inline | (144.6130, 51.3538) to (148.7569, 53.3205) |
| U5 (mirror x) | `[1,3,5-7]` | stacked | (144.9253, 45.9783) to (150.9847, 50.8588) |
| U5 (mirror x) | `[A1,B2]` | stacked | (146.3163, 35.8183) to (150.8637, 39.0478) |
| U5 (mirror x) | `[10,20,30]` | stacked | (146.9941, 29.5065) to (151.8746, 33.9935) |
| U6 (mirror y) | `[1-3]` | inline | (205.0892, 38.6538) to (210.2007, 40.6205) |
| U6 (mirror y) | `[1,2]` | inline | (206.8430, 46.2738) to (210.9869, 48.2405) |
| U6 (mirror y) | `[1,3,5-7]` | stacked | (204.6153, 50.4741) to (210.6747, 55.3546) |
| U6 (mirror y) | `[A1,B2]` | stacked | (204.7363, 62.2851) to (209.2837, 65.5146) |
| U6 (mirror y) | `[10,20,30]` | stacked | (203.4583, 67.6065) to (208.3388, 72.0935) |
| U7 (`Out` 0°) | `[1,2,3]` | stacked | (197.7513, 114.5583) to (201.0287, 119.4388) |
| U8 (`Out` 90°) | `[1,2,3]` | stacked | (241.5583, 116.4713) to (246.4388, 119.7487) |
| U9 (`Out` 180°) | `[1,2,3]` | stacked | (243.4713, 147.5783) to (246.7487, 152.4588) |
| U10 (`Small` 0°) | `[1,2]` | inline | (161.7624, 98.2549) to (162.8576, 98.8358) |
| U10 (`Small` 0°) | `[3,4]` | stacked | (161.8033, 102.7925) to (162.8167, 103.7870) |

The lines of a wrapped number run in list order, top to bottom or left to right, on
either side of the pin. For `[1,3,5-7]`:

| Symbol | Line | Ink bounds (mm) |
| --- | --- | --- |
| U1 (0°) | `1` | (45.9160, 50.6302) to (46.7941, 52.0526) |
| U1 (0°) | `3` | (45.8555, 52.2812) to (46.7941, 53.7036) |
| U1 (0°) | `5-7` | (44.5250, 53.9322) to (48.2454, 55.3546) |
| U2 (90°) | `1` | (50.6302, 131.0058) to (52.0526, 131.8839) |
| U2 (90°) | `3` | (52.2812, 131.0058) to (53.7036, 131.9444) |
| U2 (90°) | `5-7` | (53.9322, 129.5545) to (55.3546, 133.2749) |
| U3 (180°) | `1` | (105.6060, 46.1344) to (106.4841, 47.5568) |
| U3 (180°) | `3` | (105.5455, 47.7854) to (106.4841, 49.2078) |
| U3 (180°) | `5-7` | (104.2150, 49.4364) to (107.9354, 50.8588) |

KiCad splits the number at every comma before it reads markup. With `Out`'s number
changed to `[~{1,2}]`, `[_{1,2}]` or `[^{1,2}]`, the wrapped lines plot the braces as
literal characters, so those stay unmeasured. `StackedPins`' inline `[1,2]` changed to
`[~{1,2}]` plots an overbar: U1 at (43.0130, 46.0422) to (47.1569, 48.2405).

The sheet fits. Moving one symbol with `move_region` (`include: all`) on a fresh copy
checks the brace and line edges against the left frame at x = 12 and the title block's
top-left corner at (177.0022, 166.0072):

| Symbol, move (`dx, dy`) | SVG measurement | Expected result |
| --- | --- | --- |
| U7, (−185.9, 0) | Left brace tip reaches x = 11.8513; pin tip is at 12.22 and text starts at 12.9905. | Left overflow 0.1487, no intrusion. |
| U8, (−69.1, 47.0) | Enclosing box reaches (177.3388, 166.7487), but text stops at y = 165.6094 and braces at x = 176.7593. | Fits (`fits: true`). |
| U8, (−69.1, 47.0), `text_offset_ratio: 0.8` | Stacked pin shifts right by 0.381; right brace reaches x = 177.1403 at y = 166.5370. | Title-block intrusion only. |
| U8, (−68.7, 47.0) | Text stays above y = 165.6094; bottom brace enters at x = 177.1593, y = 166.5370. | Title-block intrusion only. |
| U8, (−69.1, 47.6) | Braces stay left of x = 176.7593; line `3` reaches (177.3388, 166.2094). | Title-block intrusion only. |

## `schematic_page_fit_nested_scripts_kicad10.kicad_sch`

The symbol is adapted from the stacked-pin fixture and resaved with
`kicad-cli sch upgrade --force crates/copperpour-core/tests/fixtures/schematic_page_fit_nested_scripts_kicad10.kicad_sch`
(KiCad 10.0.9). It has five pin numbers:
plain, subscript, superscript, and both nesting orders. The KiCad 10.0.9
`kicad-cli sch export svg --exclude-drawing-sheet` plot supplies the ink
bounds in `nested_pin_scripts_match_kicad_svg`. The two nested forms plot
at the subscript height and offset. Bounds include half the 0.1524 mm stroke.

## Custom multi-unit reference suffixes

KiCad formats a multi-unit symbol's reference suffix from the project's
`schematic.subpart_id_separator` (0..=126, default 0) and `schematic.subpart_first_id`
(49..=122, default 65). Finite floating-point values truncate toward zero; out-of-range
or non-numeric values fall back to defaults. When a matching sub-symbol carries a
non-empty `(unit_name "...")`, KiCad still prepends the separator and replaces the unit
number or letter with that name. Across matching sub-symbols (including De Morgan body
styles `_U_1`, `_U_2`), the last record wins, and an empty `""` clears back to the project
notation. Single-unit symbols ignore `(unit_name ...)`.

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet` on
copies of [the do-not-populate fixture](#schematic_page_fit_dnp_kicad10kicad_sch) (U1 is
`LM358`, R1 is `Device:R`). Ink bounds include half the 0.1524 mm stroke:

| Change | Text | Ink bounds (mm) |
| --- | --- | --- |
| default project | `U1A` | (101.9373, 95.7533) to (105.2950, 97.1757) |
| `sep=46`, `first=49` | `U1.1` | (101.9373, 95.7533) to (105.8998, 97.1757) |
| `sep=45`, `first=97` | `U1-a` | (101.9373, 95.7533) to (106.7464, 97.1757) |
| `sep=0`, `first=57` | `U11` | (101.9373, 95.7533) to (105.2950, 97.1757) |
| `sep=0`, `first=58` | `U1:` | (101.9373, 95.7533) to (104.6902, 97.1757) |
| `sep=0`, `first=122` | `U1z` | (101.9373, 95.7533) to (105.1740, 97.1757) |
| `sep=0`, `first=122` (unit 2) | `U1{` | (127.3373, 95.5719) to (130.3926, 97.6595) |
| `sep=0`, `first=122` (unit 3) | `U1\|` | (152.7373, 95.6324) to (155.7321, 97.5991) |
| `sep=46.9`, `first=49.9` | `U1.1` | (101.9373, 95.7533) to (105.8998, 97.1757) |
| `sep=126.9`, `first=65` | `U1~A` | (101.9373, 95.7533) to (106.2021, 97.1757) |
| `sep=0`, `first=122.9` | `U1z` | (101.9373, 95.7533) to (105.1740, 97.1757) |
| `sep=127` / `first=48` / `first=123` / `sep=-1` / `sep="."` | `U1A` | (101.9373, 95.7533) to (105.2950, 97.1757) |
| `LM358_2_1` `(unit_name "Secondary")`, default | `U1Secondary` | (127.3373, 95.7533) to (139.2824, 97.5991) |
| `LM358_2_1` `(unit_name "Secondary")`, `sep=46`, `first=49` | `U1.Secondary` | (127.3373, 95.7533) to (139.8872, 97.5991) |
| `LM358_2_1` `(unit_name "")`, default / `sep=46`, `first=49` | `U1B` / `U1.2` | (127.3373, 95.7533) to (130.7554 / 131.2998, 97.1757) |
| `LM358_2_1` `(unit_name "First")` then `"Second"` | `U1Second` | (127.3373, 95.7533) to (136.2587, 97.1757) |
| `LM358_1_1` `(unit_name "~{OPA}")`, or `sep=126` + `"{OPA}"` | `U1~{OPA}` | (101.9373, 95.4008) to (107.8955, 97.1757) |
| `R_1_1` `(unit_name "Only")` | `R1` | (52.0653, 49.7257) to (53.4877, 51.8134) |
| U1 unit 1 `(show_name yes)`, `sep=46`, `first=49` | `Reference: U1.1` | (101.9373, 95.7533) to (116.8461, 97.1757) |

`kicad-cli` fails with "Failed to load schematic" on a `(unit_name "Parent")` in the
parent symbol, on `(unit_name)` and on `(unit_name "A" "extra")`. It loads
`(unit_name 123)` and plots `U1B`, and `(unit_name Foo)` and plots `U1Foo`;
`kicad-cli sch upgrade --force` drops the first record and quotes the second.

On the unmodified `layout_library_kicad10/unit-name/metadata.kicad_sch`, `LM358_2_1` has
`(unit_name "Secondary")`, while placed U1 is unit 1 and plots `U1A` at
(101.9373, 70.3533) to (105.2950, 71.7757). On `pin_net_names_kicad10.kicad_sch` (with
`pin_net_names_sub_kicad10.kicad_sch`), `74LS00` (U4) checks De Morgan sub-symbols:

| Change | Body style | Text | Ink bounds (mm) |
| --- | --- | --- | --- |
| `74LS00_1_1` `"I"` | 1 | `U4I` | (239.9537, 157.9229) to (242.6461, 159.4057) |
| `74LS00_1_1` `"I"`, `74LS00_1_2` `"Wide"` | 1 | `U4Wide` | (238.1092, 157.9229) to (244.5511, 159.4057) |
| `74LS00_1_1` `"I"`, `74LS00_1_2` `"Wide"` | 2 | `U4Wide` | (238.1092, 157.9229) to (244.5511, 159.4057) |
| `74LS00_1_1` `"I"`, `74LS00_1_2` `""` | 1 | `U4A` | (239.7118, 157.9229) to (243.0695, 159.4057) |

On a copy of the DNP fixture, moving U1 unit 2 with `move_region` (`include: all`)
checks frame overflow (right edge at x = 285.0022) and title-block intrusion (top-left
at (177.0022, 166.0072)):

| Move (`dx, dy`) | Default `U1B` | `U1.Secondary` (`sep=46`, `first=49`) | Expected result |
| --- | --- | --- | --- |
| (148.0, 0.0) | x_max 278.7554 | x_max 287.8872 | Default fits; named overflows right by 2.8850 mm. |
| (41.0, 70.0) | (168.3373, 165.7533) to (171.7554, 167.1757) | (168.3373, 165.7533) to (180.8872, 167.5991) | Default fits; named intrudes title block only. |

## Reused sheets

`multichannel_mixer.kicad_sch` places `multichannel_channel_strip.kicad_sch` (as
`channel_strip.kicad_sch`) four times. KiCad 10.0.9's `kicad-cli sch export svg
--exclude-drawing-sheet` on the root plots each placement to its own file. These are the
plots with the Reference field of the saved `R7` moved to (13.3, 100). The frame's left
edge is at x = 12.

| Placement | Text | Ink from x | Left overflow |
| --- | --- | --- | --- |
| CH1 | `R7` | 12.2864 | none |
| CH2 | `R18` | 11.6816 | 0.3184 |
| CH3 | `R29` | 11.6816 | 0.3184 |
| CH4 | `R40` | 11.6816 | 0.3184 |

Edits to the instance records in a copy of the sheet show which one KiCad uses:

| Edit | Plotted |
| --- | --- |
| a `R1234567` record for a path that does not exist, under project `dupa` | unchanged |
| a second CH2 record, `R99999`, under another project, after the first | CH2 shows `R99999`, 6.9257 mm wide |
| CH2's `R18` changed to `""` | CH2 shows `R7`, the text drawn before it |
| CH3's record removed | CH3 shows `R18`, the text drawn before it |
| CH2's `IC3` record changed to unit 2 | CH2 shows `IC3B`, the others stay unit A |

With that last edit and `IC2`'s Reference field moved to (13.9, 100), `IC3B` starts at
x = 11.9490, 0.0510 past the frame, and the unit A texts start at 12.0397. With CH3's
`IC4` record also renamed to `IC44444`, `IC44444A` starts at x = 9.6207.

On a copy of [the do-not-populate fixture](#schematic_page_fit_dnp_kicad10kicad_sch) with
R1's record changed to unit 2, and its saved `(unit 1)` left alone, KiCad draws R1 without
its pins. The centreline corners of the X become (49.6570, 48.1330) to (51.9430, 53.4670).

## `schematic_page_fit_annotations_kicad10.kicad_sch`

A4 landscape with 16 directive labels, four rule areas and four PNG images. No Copperpour
tool or `kicad-cli` command places these items, so a script wrote them out, varying the
shape and angle of the directive label in
[the block-move fixture](rigid_block_move_kicad10.README.md). KiCad 10.0.9 then loaded
and rewrote the sheet with `kicad-cli sch upgrade --force`. The images are plain
rectangles of one colour.

Each item was plotted alone with KiCad 10.0.9 using
`kicad-cli sch export svg --exclude-drawing-sheet`. The bounds below include half the
stroke width and are in millimetres. The sheet fits.

Directive labels are 2.54 long. The round ones also show the Netclass field `HV`.

| Shape | Angle | Ink bounds |
| --- | --- | --- |
| round | 0° | (50.2158, 34.7933) to (54.7985, 38.1762) |
| round | 90° | (72.8933, 34.1014) to (76.2762, 38.6842) |
| round | 180° | (101.016, 38.0238) to (105.599, 41.2957) |
| round | 270° | (126.924, 34.1014) to (130.196, 38.6842) |
| dot | 0° | (50.4444, 50.4444) to (51.1556, 53.4162) |
| dot | 90° | (73.3044, 52.9844) to (76.2762, 53.6956) |
| dot | 180° | (101.244, 53.2638) to (101.956, 56.2356) |
| dot | 270° | (126.924, 52.9844) to (129.896, 53.6956) |
| diamond | 0° | (49.7078, 65.4558) to (51.8922, 68.6562) |
| diamond | 90° | (73.0758, 67.4878) to (76.2762, 69.6722) |
| diamond | 180° | (100.508, 68.5038) to (102.692, 71.7042) |
| diamond | 270° | (126.924, 67.4878) to (130.124, 69.6722) |
| rectangle | 0° | (49.911, 80.7974) to (51.689, 83.8962) |
| rectangle | 90° | (73.1774, 82.931) to (76.2762, 84.709) |
| rectangle | 180° | (100.711, 83.7438) to (102.489, 86.8426) |
| rectangle | 270° | (126.924, 82.931) to (130.023, 84.709) |

A label at 0° justified right points down like one at 180° justified right, and one at
180° justified left points up like one at 0° justified left.

The flag takes the pen of the label's own text, at least 0.0847 wide:

| Edit | Ink bounds |
| --- | --- |
| diamond, 0°, bold | (49.657, 65.405) to (51.943, 68.707) |
| round, 0°, thickness 0.3 | (50.142, 34.7933) to (54.7985, 38.25) |
| diamond, 0°, text size 0.2 | (49.7416, 65.4896) to (51.8584, 68.6223) |
| round, 0°, without its length and shape | unchanged |

KiCad draws a shown Netclass name in the language of its user interface, which the sheet
doesn't record. These are the round flag at 0° with `(show_name yes)` and its field
renamed, plotted with `LANG` set as given. The bounds are of the field alone:

| Saved name | Language | Drawn text | Ink bounds |
| --- | --- | --- | --- |
| `Netclass` | `en_US` | `Net Class: HV` | (52.6503, 34.7933) to (65.6237, 36.2157) |
| `Netclass` | `de_DE` | `Netzklasse: HV` | (52.6503, 34.7933) to (66.5309, 36.2157) |
| `Net Class` | `en_US`, `de_DE` | as for `Netclass` | as for `Netclass` |
| `Netzklasse`, ten other older names in Latin letters, `网络类` | `en_US` | `Net Class: HV` | as for `Netclass` |
| `Netclass`, without a value | `en_US` | `Net Class: ` | (52.6503, 34.7933) to (62.116, 36.2157) |
| `Other` | `en_US`, `de_DE` | `Other: HV` | (52.5899, 34.7933) to (61.4509, 36.2157) |

Local, global and hierarchical labels draw the same text. With the flag, or a local label
in its place, at (268.3, 38.1) and the field at (272.3, 35.56), the field ends at
x = 285.5997 in English and 286.5069 in German, past the right frame at 285.0022. The name
is therefore reported as not measured.

| Rule area | Ink bounds |
| --- | --- |
| six corners, solid | (50.7238, 101.524) to (76.2762, 120.726) |
| triangle, solid, 0.5 wide | (88.65, 101.35) to (114.55, 120.9) |
| rectangle, dashed | (126.924, 101.524) to (152.476, 120.726) |
| triangle, solid, background fill | (165.024, 101.524) to (177.876, 120.726) |

KiCad draws the edge from the last corner back to the first, and no hatching. With a line
width of −1, only a visible fill is left, without the stroke's margin. A `color` fill
without a colour is transparent, and so is an `outline` fill when the outline has none.

| Image | Resolution in the PNG | Scale | Drawn at |
| --- | --- | --- | --- |
| 60 × 30 | none, so 300 PPI | 1 | (200.66, 36.83) to (205.74, 39.37) |
| 60 × 30 | 11811 per metre, so 300 PPI | 2.5 | (196.85, 55.245) to (209.55, 61.595) |
| 41 × 21 | 3779 per metre across, 7558 down, so 94 PPI | 1 | (197.661, 75.9027) to (208.739, 81.5772) |
| 60 × 30 | 100, no unit | 0.5 | (199.39, 99.695) to (207.01, 103.505) |

KiCad cuts pixels per centimetre to a whole number and uses the horizontal resolution for
both directions. Plotting edited copies shows the other rules:

| Edit | Drawn at |
| --- | --- |
| second image, scale 0 or −2 | (200.66, 57.15) to (205.74, 59.69), as at scale 1 |
| third image, file version 20230121 | (201.4643, 77.851) to (204.9356, 79.629), 300 PPI |
| fourth image, file version 20230121 | (201.93, 100.965) to (204.47, 102.235), 300 PPI |
| 6 × 3 image at 150 per metre | 0.508 wide: 1 per centimetre is ignored |
| 6 × 3 image at 200 per metre | 30.48 wide |
| 6 × 3 image at 1, no unit | 0.508 wide: ignored |
| 60 × 30 image at 0x80000001, no unit | 300 PPI: ignored |
| 60 × 30 image with two resolutions | the first one counts |

Each row below changes one item in a copy and leaves its fields in place unless it says
otherwise. The left frame is at x = 12 and the title block's corner at
(177.0022, 166.0072).

| Change | SVG measurement | Expected result |
| --- | --- | --- |
| first image to (14, 38.1) | Starts at x = 11.46. | Left overflow 0.54. |
| dot, 90°, to (14.8, 53.34) | The dot reaches x = 11.9044. | Left overflow 0.0956. |
| round, 0°, to (176.6, 168.14) | Ring centre (176.6, 165.6) is 0.5723 from the corner, inside the outer radius of 0.5842. | Title-block intrusion. |
| round, 0°, to (176.55, 168.14) | Ring centre is 0.6085 from the corner. | Fits, though the bounding boxes overlap. |
| round, 0°, to (174, 168.9), field to (175.524, 166.36) | The field reaches (177.9985, 167.0157); the flag stays left of x = 174.5842. | Title-block intrusion. |
| six-corner area to (170, 180), (172, 160), (185, 160) | Only the closing edge enters. | Title-block intrusion. |
| six-corner area to (160, 180), (160, 160), (180, 160) | The closing edge passes the corner outside. | Fits. |
| dashed area to a step around the corner | Every edge stays outside. | Fits. |

## Non-default text pens and overbar offsets

Plotted with KiCad 10.0.9 using `kicad-cli sch export svg --exclude-drawing-sheet` and
a version 1 project holding `schematic.drawing.default_line_thickness` and/or
`schematic.drawing.overbar_offset_ratio`. Ink bounds include half the plotted stroke
width on each side and are in millimetres.

### `default_line_thickness`

When text has neither an explicit `(thickness > 0)` nor `(bold yes)`, KiCad plots it
with `default_line_thickness` (rounded to 1/254 mil, valid range 5..=1000 mil). Non-pin
text clamps stroke width to `0.25 * min(width, height)`:

| Item (size 1.27 mm, at (50, 50)) | 5 mil | 6 mil | 12 mil | 20 mil |
| --- | --- | --- | --- | --- |
| Local label `AB` (`left bottom`) | (50.1409, 48.1550) to (52.2636, 49.5520) | (50.1449, 48.1410) to (52.2930, 49.5634) | (50.1690, 48.0569) to (52.4695, 49.6317) | (50.1710, 48.0499) to (52.4842, 49.6374) |
| Global label `AB` (`input`, `left`) | (49.9365, 48.6661) to (54.8675, 51.3339) | (49.9238, 48.6534) to (54.8802, 51.3466) | (49.8476, 48.5772) to (54.9564, 51.4228) | (49.8413, 48.5709) to (54.9628, 51.4292) |
| Hierarchical label `AB` (`input`, `left`) | (49.9365, 49.2473) to (53.7241, 50.6985) | (49.9238, 49.2333) to (53.7535, 50.7112) | (49.8476, 49.1492) to (53.9300, 50.7874) | (49.8413, 49.1422) to (53.9447, 50.7938) |
| Free text `AB` (`left`) | (50.1409, 48.9973) to (52.2636, 50.3943) | (50.1449, 48.9833) to (52.2930, 50.4057) | (50.1690, 48.8992) to (52.4695, 50.4740) | (50.1710, 48.8922) to (52.4842, 50.4797) |
| Library text `AB` (`left`) | (50.1409, 49.2473) to (52.2636, 50.6443) | (50.1449, 49.2333) to (52.2930, 50.6557) | (50.1690, 49.1492) to (52.4695, 50.7240) | (50.1710, 49.1422) to (52.4842, 50.7297) |
| Text box `AB` (`width 0` or omitted) | (51.0934, 50.9427) to (53.2161, 52.3397) | (51.0974, 50.9287) to (53.2455, 52.3511) | (51.1215, 50.8446) to (53.4220, 52.4194) | (51.1235, 50.8376) to (53.4367, 52.4251) |
| Directive round flag | (49.4285, 46.8885) to (50.5715, 50.0635) | (49.4158, 46.8758) to (50.5842, 50.0762) | (49.3396, 46.7996) to (50.6604, 50.1524) | (49.3333, 46.7933) to (50.6668, 50.1588) |
| Plotted stroke (mm) | 0.127 | 0.1524 | 0.3048 | 0.3175 |

Bold text (`0.254 mm` at size 1.27 mm) and explicit `(thickness 0.2)` stay unchanged
across 5, 6, 12 and 20 mil. At size 0.2 mm, fields (`symbol`, `sheet` and `label`
fields) floor to the 0.0847 mm minimum pen before clamping to `0.25 * size` (`0.05 mm`),
whereas labels, notes, text boxes, library graphic text and directive flags clamp first
and floor after (`0.0847 mm`). An explicit `(thickness 0.01)` on a 1.27 mm symbol field
plots at `0.0847 mm`.

An unwrapped `text_box` with omitted `(stroke ...)` uses border width `0` for its
legacy text margin, matching `(stroke (width 0))` (`width 0.3` adds 0.15 mm; `width -1`
subtracts 0.5 mm).

Pin text and stacked pin numbers on `schematic_page_fit_stacked_pins_kicad10.kicad_sch`
use `default_line_thickness` without clamping:

| Symbol, pin | 6 mil | 8 mil | 20 mil |
| --- | --- | --- | --- |
| U10 `[1,2]` (0.3 mm, stroke) | 0.1524 | 0.2032 | 0.508 |
| U10 `[1,2]` (x_min, y_min, x_max) | 161.7624, 98.2549, 162.8576 | 161.7370, 98.1761, 162.8830 | 161.5846, 97.7030, 163.0354 |
| U10 `[3,4]` (x_min, y_min, x_max) | 161.8033, 102.7925, 162.8167 | 161.7779, 102.7163, 162.8421 | 161.6255, 102.2591, 162.9945 |

Pin lines and library graphics of line width 0 ignore `default_line_thickness`: KiCad
plots them at 0.1524 mm at 5, 6 and 12 mil. Library text follows it. On the coverage
fixture with R1 moved so that the named edge is nearest the frame's top (y = 12):

| R1 drawing | 5 mil | 6 mil | 12 mil |
| --- | --- | --- | --- |
| Pin end at y = 12.07, ink top | 11.9938 | 11.9938 | 11.9938 |
| Pin end at y = 12.1, ink top | 12.0238 | 12.0238 | 12.0238 |
| Width-0 rectangle, polyline, circle or arc, top at 12.07, ink top | 11.9938 | 11.9938 | 11.9938 |
| Width-0 rectangle, polyline, circle or arc, top at 12.1, ink top | 12.0238 | 12.0238 | 12.0238 |
| Added text `AB` (`left`) at y = 12.81, ink top | 12.0573 | 12.0433 | 11.9592 |

On the DNP fixture with `LM358_2_1` named `"Secondary"`, `sep=46`, `first=49`,
`U1.Secondary` plots at:

| `default_line_thickness` | Stroke (mm) | Ink bounds (mm) |
| --- | --- | --- |
| 6 mil | 0.1524 | (127.3373, 95.7533) to (139.8872, 97.5991) |
| 8 mil | 0.2032 | (127.3119, 95.7253) to (139.9126, 97.6219) |
| 20 mil | 0.3175 | (127.2548, 95.6621) to (139.9698, 97.6731) |

On the annotations fixture, the right-pointing rectangle directive flag
(`074d6431-dcfb-5140-a904-a4fc7aedc1b5`) at 8 mil plots at
`(73.1520, 82.9056)` to `(76.3016, 84.7344)`.

### `overbar_offset_ratio`

KiCad 10.0.9 accepts any finite JSON number for `overbar_offset_ratio` without clamping
(verified from `-100.0` to `1000.0`, including `meta.version: 0` and missing `meta`).
Non-numeric values (`null`, booleans, strings) fall back to `1.23`. Negative values draw
the bar below the baseline.

| Item | Ratio | Ink bounds (mm) |
| --- | --- | --- |
| Local label `~{AB}` at (50, 50) | 0.0 / 0.5 | (50.1449, 48.1410) to (52.4080, 49.5634) |
| Local label `~{AB}` at (50, 50) | 1.23 | (50.1449, 47.7885) to (52.4080, 49.5634) |
| Local label `~{AB}` at (50, 50) | 2.0 | (50.1449, 46.8106) to (52.4080, 49.5634) |
| Local label `~{AB}` at (50, 50) | −1.0 | (50.1449, 48.1410) to (52.4080, 50.7730) |
| Local label `~{ }` at (50, 50) | 1.23 / 2.0 / −0.5 | y: 47.7885..47.9409 / 46.8106..46.9630 / 49.9856..50.1380 |
| Local label `_{~{A}}` at (50, 50) | −0.5 | (50.1207, 48.5353) to (50.9504, 50.1380) |
| Text box `~{AB}` at (50, 50) (`width 0`) | 1.23 / 2.0 / −1.0 | y: 50.5762..52.3511 / 49.5983..52.3511 / 50.9287..53.5607 |
| DNP `U1~{OPA}` | 1.23 / 1.5 / −0.5 | (101.9373, 95.4008 / 95.0579 / 95.7533) to (107.8955, 97.1757 / 97.1757 / 97.7503) |
| Coverage global label `~{SIGNAL}` at (20.32, 13.5) | 1.23 / 2.5 / −1.5 | y: 12.1534..14.8466 / 10.8587..14.8466 / 12.1534..16.0911 |
| Sheet `Sheetname` `~{SH}` at (50, 45) | 2.0 (12 mil) / −0.5 (6 mil) | (50.1751, 42.0758) to (52.7659, 44.9810) / (50.1510, 43.4903) to (52.5894, 45.4873) |
| Hierarchical label `~{AB}` at (50, 50) | 2.0 (12 mil) / −0.5 (6 mil) | (49.8476, 47.8188) to (54.0450, 50.7874) / (49.9238, 49.2333) to (53.8685, 51.2303) |

Global-label outlines and symbol-field `GetTextBox` boxes do not resize with
`overbar_offset_ratio`, so large or negative values push the bar past the outline. Pin
text (names `~{CLK}`, pin numbers `~{1}`, inline `[~{1,2}]` and wrapped stacked
`[~{1},~{2}]`) ignores `overbar_offset_ratio` completely and always plots overbars at
`1.23`.

A small `label_size_ratio` lets the overbar leave a global label's outline even at 1.23.
Global label `~{AB}` (`input`, `left`) at (50, 50), 6 mil:

| `label_size_ratio` | Ink bounds (mm) |
| --- | --- |
| 0 | (49.9238, 48.9716) to (53.4513, 50.8703) |
| 0.1 | (49.9238, 48.9716) to (53.8323, 50.9973) |
| 0.375 (default) | (49.9238, 48.6534) to (54.8802, 51.3466) |

Frame-overflow checks against A4 landscape (top edge `12.0`, bottom edge `198.0072`):

- Coverage local label `AB` at `(50.8, 13.9)`: fits at 6 mil (`y_min 12.0410`), top
  overflow `0.0431` at 12 mil (`y_min 11.9569`).
- Coverage local label `~{SIGNAL}` at `(50.8, 14.0)`: top overflow `0.2115` at `1.23`,
  `1.1894` at `2.0`.
- Coverage local label `~{SIGNAL}` at `(50.8, 198.0)`: fits at `1.23`, bottom overflow
  `1.4008` at `-1.5`.
- Coverage global label `~{SIGNAL}` at `(20.32, 13.5)`: fits at `1.23`, top overflow
  `1.1413` at `2.5`.
- Coverage unwrapped `text_box` `~{AB}` at `(50, 12.1)`, size `(20, 8)`, `width 0`: fits
  at `1.23`, top overflow `0.3017` at `2.0`.

## Localized sheet file prefix (`rigid_block_move_kicad10.kicad_sch`)

When a hierarchical sheet's `Sheetfile` (or KiCad 6 `Sheet file`) property has
`(show_name no)`, KiCad draws the `File: ` prefix in the language of its user interface,
which the sheet does not record. Across all 45 KiCad 10.0.9 locales installed on the test
machine (`LANGUAGE=<code> kicad-cli sch export svg --exclude-drawing-sheet`), the prefix
spans:

- travel from 1.18 em (`ko`, `파일: `) to 8.04 em (`ta`, `கோப்பு: `) / 7.37 em (`fi`,
  `Tiedosto: `);
- left stroke bearing from 2/21 (`el`, `fi`, `zh_CN`) to 5/21 (`en`, `de`, `ro`, `ta`);
- vertical reach up to 23/21 above baseline (`zh_CN`, `zh_TW`) and 10/21 below (`ro`,
  `Fișier:`).

The bounds below were measured on `rigid_block_move_kicad10.kicad_sch` (sheet file field
at `(121.92, 114.935, 0)`, `left top`, size `1.27`):

| Case | `LANGUAGE` | Drawn text | Ink bounds |
| --- | --- | --- | --- |
| default | `ko` | `파일: rigid_block_move_child_kicad10.kicad_sch` | (122.1859, 114.9112) to (163.4617, 116.757) |
| default | `da` | `Fil: rigid_block_move_child_kicad10.kicad_sch` | (122.2463, 114.9112) to (165.8203, 116.757) |
| default | `en` | `File: rigid_block_move_child_kicad10.kicad_sch` | (122.2463, 114.9112) to (166.9089, 116.757) |
| default | `de` | `Datei: rigid_block_move_child_kicad10.kicad_sch` | (122.2463, 114.9112) to (168.2998, 116.757) |
| default | `fi` | `Tiedosto: rigid_block_move_child_kicad10.kicad_sch` | (122.0649, 114.9112) to (171.3235, 116.757) |
| default | `ro` | `Fișier: rigid_block_move_child_kicad10.kicad_sch` | (122.2463, 114.9112) to (168.6628, 116.8779) |
| default | `zh_CN` | `文件: rigid_block_move_child_kicad10.kicad_sch` | (122.0649, 114.7298) to (167.2113, 116.757) |
| default | `ta` | `கோப்பு: rigid_block_move_child_kicad10.kicad_sch` | (122.2463, 114.9112) to (172.1701, 116.757) |
| at `(239.42, 114.935)` | `en` | `File: rigid_block_move_child_kicad10.kicad_sch` | (239.7463, 114.9112) to (284.4089, 116.757) |
| at `(239.42, 114.935)` | `de` | `Datei: rigid_block_move_child_kicad10.kicad_sch` | (239.7463, 114.9112) to (285.7998, 116.757) |
| empty value | `en` | `File: ` | (122.2463, 114.9112) to (125.9064, 116.3336) |
| empty value | `de` | `Datei: ` | (122.2463, 114.9112) to (127.2973, 116.3336) |
| empty value | `ro` | `Fișier: ` | (122.2463, 114.9112) to (127.6603, 116.8779) |
| empty value | `ta` | `கோப்பு: ` | (122.2463, 114.9112) to (131.1676, 116.3336) |
| `(show_name yes)` | `en`, `de` | `Sheetfile: rigid_block_move_child_kicad10.kicad_sch` | (122.1859, 114.9112) to (171.8074, 116.757) |
| `Sheet file`, `(show_name yes)` | `de` | `Sheetfile: rigid_block_move_child_kicad10.kicad_sch` | (122.1859, 114.9112) to (171.8074, 116.757) |
| value `A` at `(11.8, 114.935)` | `en` / `fi` | `File: A` / `Tiedosto: A` | x_min 12.1263 / 11.9449 |
| value `A` at `(180, 164.6)` | `en` / `ro` | `File: A` / `Fișier: A` | y_max 165.9986 / 166.5429 |

With value `child.kicad_sch` at `(121.92, 114.935)` for `en`, `de` and `fi`:

| Angle | Justify | `en` ink bounds | `de` ink bounds | `fi` ink bounds |
| --- | --- | --- | --- | --- |
| 0° | `right top` | (102.5121, 114.9112) to (121.5936, 116.4546) | (101.1212, 114.9112) to (121.5936, 116.4546) | (97.9161, 114.9112) to (121.5936, 116.4546) |
| 0° | `top` | (112.3792, 114.9112) to (131.4607, 116.4546) | (111.6838, 114.9112) to (132.1562, 116.4546) | (109.9905, 114.9112) to (133.668, 116.4546) |
| 90° | `left top` | (121.8962, 95.5271) to (123.4396, 114.6086) | (121.8962, 94.1362) to (123.4396, 114.6086) | (121.8962, 91.1125) to (123.4396, 114.79) |

The project's `default_line_thickness` and `overbar_offset_ratio` apply to the whole
field, prefix included. Plotted at the default position with `LANGUAGE=<code>` and a
matching installed `LANG` (without one, KiCad stayed in English):

| Value | Pen, ratio | `LANGUAGE` | Ink bounds |
| --- | --- | --- | --- |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `ko` | (122.21, 114.827) to (163.638, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `en` | (122.27, 114.827) to (167.085, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `de` | (122.27, 114.827) to (168.476, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `fi` | (122.089, 114.827) to (171.5, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `ro` | (122.27, 114.827) to (168.839, 116.946) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `zh_CN` | (122.089, 114.646) to (167.388, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 12 mil, 1.23 | `ta` | (122.27, 114.827) to (172.347, 116.825) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `ko` | (122.212, 114.82) to (163.653, 116.831) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `en` | (122.272, 114.82) to (167.1, 116.831) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `de` | (122.272, 114.82) to (168.491, 116.831) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `fi` | (122.091, 114.82) to (171.515, 116.831) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `ro` | (122.272, 114.82) to (168.854, 116.952) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `zh_CN` | (122.091, 114.639) to (167.402, 116.831) |
| `rigid_block_move_child_kicad10.kicad_sch` | 20 mil, 1.23 | `ta` | (122.272, 114.82) to (172.361, 116.831) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `ko` | (122.186, 113.581) to (137.881, 116.455) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `en` | (122.246, 113.581) to (141.328, 116.455) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `de` | (122.246, 113.581) to (142.719, 116.455) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `fi` | (122.065, 113.581) to (145.742, 116.455) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `ro` | (122.246, 113.581) to (143.082, 116.878) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `zh_CN` | (122.065, 113.581) to (141.63, 116.455) |
| `~{child}.kicad_sch` | 6 mil, 2.0 | `ta` | (122.246, 113.581) to (146.589, 116.455) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `ko` | (122.21, 114.827) to (138.057, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `en` | (122.27, 114.827) to (141.504, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `de` | (122.27, 114.827) to (142.895, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `fi` | (122.089, 114.827) to (145.919, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `ro` | (122.27, 114.827) to (143.258, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `zh_CN` | (122.089, 114.646) to (141.807, 117.612) |
| `~{child}.kicad_sch` | 12 mil, -1.0 | `ta` | (122.27, 114.827) to (146.766, 117.612) |
