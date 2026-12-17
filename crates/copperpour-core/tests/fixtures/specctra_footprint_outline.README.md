# Specctra fixtures: outlines the board and its footprints draw

These boards are derived from `specctra_two_resistors.kicad_pcb`, its title-block date
cleared, made by `specctra_footprint_outline.generate.py` with KiCad 10.0.8's `pcbnew`
Python API (`pcbnew.Version()` 10.0.8, `FullVersion()` `10.0.8-10.0.8~ubuntu24.04.1`).
Each board is saved with `pcbnew.SaveBoard` and re-saved with
`kicad-cli pcb upgrade --force`. Every footprint is built in the script; no library
footprint is used. `pcbnew` and `kicad-cli` must be on the path. Run it with

```text
python3 specctra_footprint_outline.generate.py [SRC_DIR [OUT_DIR]]
```

where `SRC_DIR` holds `specctra_two_resistors.kicad_pcb` and `OUT_DIR` receives the
outputs (the three boards and their DSNs, then the boards of `specctra_outline_<case>`
below); both default to the script's directory. The script prints the version it ran on
and fails on anything unexpected. UUIDs differ on each run.

## `specctra_footprint_outline.kicad_pcb`

The base board's four `Edge.Cuts` lines are removed. Footprint `TAB1` draws the right-hand
edge: a 14 mm `fp_line`, a half-round tongue of 6 mm radius (`fp_arc`) and a 14 mm
`fp_line`. Pad `1` (`VCC`) is at local (-4, 12) and pad `2` (`GND`) at (-4, -12), inside
the board. It is saved as `(at 130 50 30)` on the back, with the arc through local (6, 0)
and the board toward local -x: the line ends sit at (120, 32.679492) and (140, 67.320508)
mm and the tongue points out of the board. Three board `gr_line`s from those ends round
(80, 30) and (80, 70) mm close the outline: none of the board's own lines closes it.

KiCad's `BOARD::GetBoardPolygonOutlines` builds one outline from it, with no hole, and
`ExportSpecctraDSN` writes a boundary that follows the tongue.

## `specctra_footprint_outline_half_um.kicad_pcb`

The same board with `TAB1` moved down by whole nanometres (8 nm, to (130, 50.000008) mm)
so that its upper end lies on a half micrometre, at y = 32679500 nm (x = 120 mm), where a
board line's coordinate and a footprint's end can round to different micrometres: the
file writes the line in millimetres, which the reader multiplies by 1000.0 and rounds, and
the footprint's end is whole nanometres. The script searches whole-nanometre moves for one
where the two roundings of the old arithmetic differ and the file reads back to the end
the board line was written at.

## `specctra_footprint_outline_slot.kicad_pcb`

The base board with its four `Edge.Cuts` lines, and `SLOT1` at (105, 60) mm: a footprint
that draws a closed 6 x 2 mm rectangle of four `fp_line`s, with a pad outside each end.
The board's own lines close, so nothing a footprint draws is needed. KiCad builds one
outline with one hole, and writes the rectangle as a `keepout` polygon beside an
unchanged boundary. Without the board's four lines, KiCad builds no outline from it.

## Native exports

Each board has a `.native-kicad-10.dsn` from `pcbnew.ExportSpecctraDSN` on the saved
board. Only the absolute output path in the root `(pcb ...)` atom was normalized to
`board.dsn`.

## Boards of every shape kind: `specctra_outline_<case>`

Each is the base board with its four `Edge.Cuts` lines dropped and the shapes below
drawn in their place, saved as above, with KiCad's own DSN beside it wherever
`ExportSpecctraDSN` writes one, whether or not `GetBoardPolygonOutlines` builds an
outline. The script prints, for each, what KiCad builds: outlines, and the holes in each.

| case | what is drawn | KiCad builds |
|---|---|---|
| `rect` | one `gr_rect`, (80, 30) to (130, 70) mm | 1 outline, 0 holes |
| `rounded_rect` | the same rectangle with 4 mm corners | 1, 0 |
| `circle` | one `gr_circle`, centre (105, 50), radius 20 mm | 1, 0 |
| `polygon` | one `gr_poly`, a pentagon with a notch in its bottom edge | 1, 0 |
| `curve` | three `gr_line`s and a `gr_curve` (Bezier) for the bottom edge | 1, 0 |
| `holes` | a `gr_rect` outline and, inside it, a `gr_circle`, a `gr_poly`, four `gr_line`s and a `gr_rect` | 1, 4 |
| `footprint_holes` | four lines, and FPH1 drawing a rectangle, a circle, a polygon and a line closed by a Bezier curve, with a pad outside them | 1, 4 |
| `turned_footprints` | four lines, ROT1 turned 30 degrees and ROT2 flipped left/right and turned 150 degrees, each drawing two closed loops, with a pad outside | 1, 4 |
| `back_turned` | four lines, BK1 flipped onto B.Cu and turned 37 degrees, drawing a line closed by a Bezier curve and a rectangle (a polygon once KiCad turns it), and BK2 flipped and turned 90 degrees, drawing a rectangle and a rounded rectangle, each with a pad outside | 1, 4 |
| `text` | four lines, and text on `Edge.Cuts` in the board and in the footprint TXT1 | 1, 0 |
| `gap_inside` | four lines, the top one stopping 0.0099 mm short of the right one | 1, 0 |
| `gap_at_epsilon` | the same with a gap of exactly 0.01 mm | 1, 0 |
| `footprint_bridge` | four lines, the top one stopping 0.004 mm short of the right one, and BRG1 drawing a 0.004 mm line across the gap, with a pad inside the outline | 1, 0 |
| `trapezoid` | four lines, and a 6 x 2 mm closed loop with a copper pad inside it and a trapezoid pad on `F.Paste` alone | 1, 1 |
| `front_inner_back` | the same with a `front_inner_back` padstack on the paste pad | 1, 1 |
| `crossing` | two overlapping `gr_rect`s | 1, 0 |
| `touching` | four lines, and a slot whose left edge lies along the board's left edge | 1, 0 |
| `bowtie` | four lines that cross each other | none |
| `stray_line` | four lines, and inside them a line of 0.004 mm | none |
| `pad_offset` | four lines, and OFF1, clear of them to the right: a closed 6 x 2 mm loop of lines with one pad at its centre whose shape is offset 8 mm out of the loop | 1, 0 |

What KiCad writes for the cases the Rust writer does not take:

- `crossing`: the first rectangle less the second, the path
  `(110, 35) (100, 35) (100, 70) (80, 70) (80, 30) (110, 30)` (mm, board coordinates).
  KiCad treats the two contours as crossing (`findCrossingContours`) and builds the
  polygon with boolean operations.
- `touching`: the board less the slot, the path
  `(130, 70) (80, 70) (80, 61) (86, 61) (86, 59) (80, 59) (80, 30) (130, 30)`, from
  `BooleanSubtract` of the footprint's hole.
- `gap_at_epsilon`: its DSN is the closed rectangle's (`rect`), byte for byte, since the
  chain closes on a gap that is exactly the epsilon and keeps its corner; in
  `gap_inside` the top line links across the gap and its end is a vertex.
- `footprint_bridge`: BRG1's line fails as a loop of its own, so KiCad keeps it for the
  board's outline, where it joins the top and right lines; the boundary keeps both its
  ends, (129.996, 30) and the corner (130, 30) that `gap_inside` drops.

- `bowtie` and `stray_line`: KiCad builds no outline (it warns "Board outline is
  malformed") and writes the bounding box of the `Edge.Cuts` shapes grown by half the
  0.05 mm stroke, the path `(79.975, 29.975)` to `(130.025, 70.025)` mm, with no
  keep-out. `stray_line`'s 0.004 mm line is closed on itself by the 0.01 mm chaining
  epsilon, its two segments run over each other, and the self-intersection check fails.
- `pad_offset`: one outline and no hole. The pad's centre, offset out of the loop by the
  `(offset 8 0)` written inside its `(drill ...)`, lies outside the loop, so the loop is a
  cut-out clear of the outline; the boundary is the board's rectangle.

## Sessions

`specctra_footprint_outline_slot.native-kicad-10.freerouting-2.6.0.ses` is Freerouting
2.6.0's unedited output for `specctra_footprint_outline_slot.native-kicad-10.dsn` (OpenJDK
25.0.5.1). The jar is built from the source at tag `v2.6.0` (`aa7d6c0a`) with its
analytics, update check, MCP WebSocket endpoint and Google Sheets API-key lookup left
out, and nothing in its router, board or Specctra code changed; the release jar was not
run. Its SHA-256 is `71491e71ab8b08d11f31bc5ec8358b038ee3a645f70c952658ee015abd230828`:

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  -de specctra_footprint_outline_slot.native-kicad-10.dsn \
  -do specctra_footprint_outline_slot.native-kicad-10.freerouting-2.6.0.ses -mp 20
```

It completes with no clearance violation.

`specctra_footprint_outline_slot.rust.dsn` is the Rust writer's export of the slot board
(a test asserts the export equals it), and
`specctra_footprint_outline_slot.rust.freerouting-2.6.0.ses` is the same jar's unedited
output for it: 4 of 4 pins escaped, 0 unrouted, 0 violations, 21.10 mm of copper in all
(two nets, four wire segments, no bend, no via). The DSN is committed because it is
the input of that session; it is the Rust writer's output, not KiCad's.

## Tests

`crates/copperpour-routing/src/specctra/tests.rs` compares the Rust export with KiCad's:

- `exporter_reads_an_outline_a_footprint_helps_draw` and
  `a_board_end_and_a_footprint_end_on_a_half_micrometre_join`: the boundary of the first
  two boards.
- `a_footprint_slot_is_written_as_a_keepout_beside_the_boundary`: the third board's
  boundary and keep-out. It also gives, with its board lines renamed, the loop a footprint
  draws with its pads outside it, and with its pads moved inside it.
- `board_shapes_make_the_boundary_kicad_writes`,
  `loops_inside_the_outline_are_written_as_keepouts_kicad_writes` (`holes`,
  `footprint_holes`, `turned_footprints`, `back_turned`),
  `text_on_edge_cuts_is_not_a_shape`,
  `a_gap_of_the_chaining_epsilon_or_less_is_joined` and
  `a_pad_is_outside_its_footprints_loop_by_the_offset_in_its_drill`: the
  `specctra_outline_<case>`
  boards. The pad's copper in the Rust DSN of `pad_offset` is not compared.
- `a_circular_hole_is_covered_by_its_keepout`: every point of `holes`' 3 mm circle lies in
  the Rust keep-out, whose corners are no more than 5 um out of it.
- `kicad_draws_the_bounding_box_where_it_builds_no_outline`: KiCad's box for `bowtie` and
  `stray_line`.
- `a_footprint_line_that_is_no_loop_alone_completes_the_outline`: the boundary of
  `footprint_bridge`, with both ends of BRG1's line as vertices.
- `loops_that_cross_or_touch_are_left_to_the_native_exporter`,
  `a_pad_it_cannot_place_against_a_loop_is_left_to_the_native_exporter` and
  `a_self_crossing_outline_is_refused`: the refusals the boards above show.
- `kicads_dsn_of_a_board_with_holes_is_adopted`,
  `a_session_for_a_board_with_a_hole_is_planned` and
  `a_session_for_the_rust_dsn_of_a_board_with_a_hole_is_planned`: the adoption and the
  import.

The tests drawn in the file itself (a stray line, a segment under a micrometre, a vertex
passed twice, a rotated rectangle, pad shapes, nested loops, the caps) have no fixture.

| File | SHA-256 |
|---|---|
| `specctra_footprint_outline.kicad_pcb` | `ed678f6a92613e2049a8724daaf80cc5bb1929f73852c72f766acc962c879bca` |
| `specctra_footprint_outline.native-kicad-10.dsn` | `e188f527a9a9b4a4f436123b2a8205978427e484c64490761093fcc4a62fa775` |
| `specctra_footprint_outline_half_um.kicad_pcb` | `b91d8e8c5d7273ef2b3e1d8d3e4aebadebac4c5a81894821e6e5f41e9a8a6c77` |
| `specctra_footprint_outline_half_um.native-kicad-10.dsn` | `5fa215fcffe2c413e4da8e0369abc4e2359ff8e152d340ada9cdb24de0d2bb53` |
| `specctra_footprint_outline_slot.kicad_pcb` | `e83fdcff31f822aecbe86ae368494b6721616fdac3f6b4ecd19bd1862d366421` |
| `specctra_footprint_outline_slot.native-kicad-10.dsn` | `3f82e6de386359c4bf2f8ae90bb6b1f50a113cd230c92be4e2f9c8db61925566` |
| `specctra_footprint_outline_slot.rust.dsn` | `7b927f6d963238dc2b33342cfaab387719c0878d7f99c810409c3796d131d5fb` |
| `specctra_outline_back_turned.kicad_pcb` | `b5867d11479331de23e20cdcfbbef16ac1dc7ef83ed603c0d5bfbea81a9d8fcc` |
| `specctra_outline_back_turned.native-kicad-10.dsn` | `0f307a9bfab0857cfd9505689ba49fc033d0549d71dafa5f1c7dbc04b16dcb8c` |
| `specctra_outline_bowtie.kicad_pcb` | `7e81c90690aeda903cacc89e54308b9292335b89016cc242efbcabc447aeeb7c` |
| `specctra_outline_bowtie.native-kicad-10.dsn` | `727b7fa4bdfeb1c20bcbf33eaeb15e105d1a7a25067715b3c711fa8594d99349` |
| `specctra_outline_circle.kicad_pcb` | `90a94f01b21bdcaff7d573190c045395e88423550cfa1c90a6227be0e21eea08` |
| `specctra_outline_circle.native-kicad-10.dsn` | `c8f3f69a2d5dfd0f46490b2c552c77685404a69ee02aa97f4908f5475bb65fdd` |
| `specctra_outline_crossing.kicad_pcb` | `cc386523c1525666bce84d8b6be4e74918eee354cf868ce0e611d039871bfe4a` |
| `specctra_outline_crossing.native-kicad-10.dsn` | `9a74fa540765c1c17e01985a3582eb793fe61ffc3b16d2012725ed1e481e8786` |
| `specctra_outline_curve.kicad_pcb` | `4b1078691b6feea83c3f8829985208ae0d2c89e87689bcbe20da5309ad6b72ec` |
| `specctra_outline_curve.native-kicad-10.dsn` | `f9232c906a307935df4aad982fccc044a0b25f968ac414189206929cac9bce7a` |
| `specctra_outline_footprint_bridge.kicad_pcb` | `966243c3437a9cb5f85e7351ff6de522306f0158323a78e02895302cde84046a` |
| `specctra_outline_footprint_bridge.native-kicad-10.dsn` | `f47e3a7308dcf357078f2cbb841d1826e15c539826e9357db3d576a7279589bd` |
| `specctra_outline_footprint_holes.kicad_pcb` | `2c6dbb95d55afd239e7e2c974fe148fb14a3a7ae4cdee217ee925d563e1d18c3` |
| `specctra_outline_footprint_holes.native-kicad-10.dsn` | `e182bc52038606f05a78a370b9b2e5ae0916b30d477a6a46c72458c6de1f907d` |
| `specctra_outline_front_inner_back.kicad_pcb` | `784749e7312414d82d8cd69596da61cb16a719819a2d6353ecca72eab504bd44` |
| `specctra_outline_front_inner_back.native-kicad-10.dsn` | `9c70837f7941c3220a4af5a0d227c6f359930abddc6e2b976e22f0c4809cb7d7` |
| `specctra_outline_gap_at_epsilon.kicad_pcb` | `7cbb0c5d8ec7f5c1beaa66a20b29254b7447e74bf2d81217cea27b9d3cf26050` |
| `specctra_outline_gap_at_epsilon.native-kicad-10.dsn` | `5740218fba7b5349098253e421598d43d45e4f233597a6c89b0fca041b7d19da` |
| `specctra_outline_gap_inside.kicad_pcb` | `6bd2649dcaa635a7292c0d3dae453827036f971dd8b11389e365fe6364d7fe46` |
| `specctra_outline_gap_inside.native-kicad-10.dsn` | `81f4cd95056e200b6c8c35e3c7380f4ca9f3f1e73af3d357b861510e5ad300f9` |
| `specctra_outline_holes.kicad_pcb` | `5de6b472a4e9cdc1f1eae39f386d2710003e8d718d97d55c5f5cf315774659cb` |
| `specctra_outline_holes.native-kicad-10.dsn` | `9039cd0e5fae19d83789f2c7a67b440bc94d1e08916db49d02d05c334f5c3508` |
| `specctra_outline_pad_offset.kicad_pcb` | `0470ad47a20949e1f9ebe07c04b5fdf4df02cfd47bc6179622fd069a429278a0` |
| `specctra_outline_pad_offset.native-kicad-10.dsn` | `48bcd6a7ea0dc7bb232001bd8b2deebb67d2035af65f2d05ae34d215287a374a` |
| `specctra_outline_polygon.kicad_pcb` | `7ffe5de9e21bbfbddbf83aec1f91589d1e617d35b29cb3528a16e88ea23496d8` |
| `specctra_outline_polygon.native-kicad-10.dsn` | `a7b06ac82c835f80b320edf9c2972e1d7ba35e2e701393aba5fab5e822de7615` |
| `specctra_outline_rect.kicad_pcb` | `dab2603c64b441a57de7ccb65c2ab7cecaa3964c5ebf1525fcd22066029c568c` |
| `specctra_outline_rect.native-kicad-10.dsn` | `5740218fba7b5349098253e421598d43d45e4f233597a6c89b0fca041b7d19da` |
| `specctra_outline_rounded_rect.kicad_pcb` | `ffd1fba60680c2e66079702ca529a79c27adfe6f4d1165c5d327cba3affa49bb` |
| `specctra_outline_rounded_rect.native-kicad-10.dsn` | `bcee8c6e64cdb5305a7217198320a56da8a1ea830e6b269d761b1b4e6aa458e8` |
| `specctra_outline_stray_line.kicad_pcb` | `61d706969b1cd0a09d4189f27599d66b1e2bac61c89dfeac2dca7f9291f02ae9` |
| `specctra_outline_stray_line.native-kicad-10.dsn` | `727b7fa4bdfeb1c20bcbf33eaeb15e105d1a7a25067715b3c711fa8594d99349` |
| `specctra_outline_text.kicad_pcb` | `de60f44de2b164c81ad8b1442c158dbbec6167a860b916f03adbb69654c8f42d` |
| `specctra_outline_text.native-kicad-10.dsn` | `8c5e2920c92c0e6525d0b92141f24f00ce04ac636cbf1e23fd2960abdc2881a5` |
| `specctra_outline_touching.kicad_pcb` | `971bfd868d296111f801a3bdcce2b2d24d2b185f49e23b4046880f64abeb0444` |
| `specctra_outline_touching.native-kicad-10.dsn` | `09273c5fc9df6c1efa5092bdb15da2162aa2bc44546e2887b444f7f002267925` |
| `specctra_outline_trapezoid.kicad_pcb` | `57fa788738e6b96b722e6c00a9135546e92bb6db6246db6d7166e879ecae6fb6` |
| `specctra_outline_trapezoid.native-kicad-10.dsn` | `214e2326b53119402bc3ceea8f9c05700c1d52aa15a9775e5a47efd69a4a111e` |
| `specctra_outline_turned_footprints.kicad_pcb` | `9b68d68647ead8deca5b41c5af29c84e5bea196fed807e363662f31ab12023e4` |
| `specctra_outline_turned_footprints.native-kicad-10.dsn` | `aad87979aed521f5cca998eb9a5ce0aca81f81731982fc31bc20c757c6b2b7d4` |
| `specctra_footprint_outline_slot.native-kicad-10.freerouting-2.6.0.ses` | `f4d72cd4c96e7b4953112f009f678968fdf8163653dc64aa9d06951e177b2258` |
| `specctra_footprint_outline_slot.rust.freerouting-2.6.0.ses` | `1378695b3dcba2302d8d13c5b91dc0e2bb391ee54cb627327d539db4eafd18ba` |
