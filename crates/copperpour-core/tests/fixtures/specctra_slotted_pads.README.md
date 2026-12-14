# Specctra fixtures: slots, offset copper and drills that share copper

All boards are `specctra_two_resistors.kicad_pcb` with its title-block date cleared and
footprints added by `specctra_slotted_pads.generate.py`, using KiCad 10.0.8's `pcbnew`
API, then re-saved with `kicad-cli pcb upgrade --force`. Every footprint is built in the
script; none is a stock footprint. Pad numbers are as KiCad reloads them; KiCad gives a
non-plated pad no number. The script prints the KiCad version and stops on any pad
attribute, shape, size, drill, offset, layer or net, or any written drill or offset, that
is not the one listed here. Each `.native-kicad-10.dsn` is KiCad's
`pcbnew.ExportSpecctraDSN` of its board, with only the absolute output path in the root
`(pcb ...)` atom normalized to `board.dsn`. KiCad gives every pad a new UUID on each run
and may name an image and order its pins differently, so a regenerated board and DSN do
not match the hashes below byte for byte; what the script asserts holds each time.

This one README covers every board the script writes, as
`specctra_duplicate_mp.README.md` covers `specctra_duplicate_mp_split_nets` and
`specctra_duplicate_mp_stacked`, and `specctra_oval_pads.README.md` its `_odd` DSN.

## Plated slots: `specctra_slotted_pads`

- `J1` (`Slots:SLOTS_A`) at `(92, 60)` mm, turned 90 degrees: pad 1 a `1.2 x 1.75` mm
  rectangle with `(drill oval 1 0.6)` on `VCC`; pad 2 a `1.2 x 1.75` mm oval with
  `(drill oval 0.75 1.2)` on `GND`;
- `J2` (`Slots:SLOTS_B`) at `(120, 60)` mm: pad 1 a `1.4 x 1.4` mm rectangle with
  `(drill oval 0.8)` (KiCad leaves the second number out when both sides are equal) on
  `VCC`; pad 2 a `1.2 x 1.75` mm oval with the round `(drill 0.75)` on `GND`;
- `J3` (`Slots:SLOTS_C`) at `(105, 40)` mm: the copper of `J1`'s pads with narrower
  holes, `(drill oval 1 0.5)` and the round `(drill 0.5)`, so KiCad's DSN gives each pair
  one padstack.

KiCad writes the same padstack for a slot as for a round drill of that copper, and no
drill.

## Copper offset from the hole: `specctra_pad_offsets`

KiCad files a pad's copper offset inside its drill, `(drill 0.5 (offset 0.2 -0.15))`, and
for a surface-mount pad as `(drill (offset 0.1 -0.2))`. Its DSN shifts the copper by it
and names the padstack after it, so pads that differ only by offset are two padstacks.

- `J1` at `(92, 60)` mm, turned 90 degrees: a rectangle, round drill 0.5 mm, offset
  `(0.2, -0.15)`; an oval, slot `0.6 x 1`, offset `(-0.15, 0.2)`;
- `J2` at `(118, 60)` mm, turned 30 degrees: a `1.6` mm circle, drill 0.6 mm, offset
  `(0.3, 0.1)`; a rounded rectangle with a slot `0.5 x 0.8`, offset `(0.1, -0.2)`,
  turned 20 degrees;
- `J3` at `(100, 40)` mm, surface mount: a circle, a rectangle, an oval turned 45 degrees
  and a rounded rectangle, each with an offset;
- `J4` at `(118, 40)` mm, on the bottom (`Flip`, from -30 degrees): a through-hole
  rectangle turned 25 degrees with offset `(0.15, 0.2)` before the flip, and a
  surface-mount oval 3 mm from it.

## Offsets adoption reads as KiCad prints them: `specctra_offset_cases`

`J1` at `(92, 60)` mm, with pads 3 mm apart:

- pad 1 a `1.6` mm circle with a round `0.6` mm drill, its copper shifted
  `(0.34, 0.34)`: inside its bounding box and inside the circle, 19 um from its edge;
- pad 2 a `1.2 x 1.75` mm oval with a round `0.5` mm drill, shifted `(0.1472, -0.047218)`.
  The spine's end is -275 + 47.218 um, which as a double is -227.78199999999998, not the
  double nearest -227.782; KiCad prints it to six figures
  (`147.2 -227.782 147.2 322.218`), and the script asserts that line;
- pad 3 a `1.4` mm square with `(drill oval 0.8 (offset 0.2 0.1))`: an oval drill of
  equal sides, which is one number, and an offset.

`specctra_offset_rect_fraction` is `J1` with a `1.2 x 1.75` mm rectangle shifted
`(0.2005, -0.15)`, whose corners in KiCad's DSN are on half micrometres.

## Custom copper with two drills: `specctra_custom_drills`

`J1` at `(92, 60)` mm: two through-hole pads of custom shape, a `1` mm circular anchor
under a polygon of `3 x 1` mm, one with a round `0.5` mm drill (pad 1) and one with
`0.7` mm (pad 2), 3 mm apart. KiCad's DSN has one custom padstack for both.

## Non-plated slots: `specctra_slotted_holes`

- `H1` at `(105, 54)` mm, turned 90 degrees: a round hole of 1 mm; a `2 x 1` mm slot on
  no copper layer, whose centre is at `(105, 50)` mm, on the line between `R1` and `R2`;
  a `1 x 2` mm slot with copper layers turned 20 degrees;
- `H2` on the bottom at `(120, 45)` mm, turned 20 degrees before the flip: a `0.8 x 1.6`
  mm slot on no copper layer; a `1.6 x 0.8` mm slot with copper layers turned 15
  degrees;
- `H3` at `(95, 40)` mm: a round hole of 1.2 mm whose drill is oval with equal sides,
  `(drill oval 1.2)`.

KiCad's DSN of this board has the two round holes' keep-out circles on each layer and
nothing for a slot on no copper layer; a slot with copper layers is written as a pad.
KiCad's keep-out for a hole is a circle of the drill's x size on a circular pad, which
covers a slot only when x is its longer side, and each slot here is on an oval pad. This
DSN is not the oracle for Copperpour's keep-outs: those are checked against KiCad's own
pin and padstack of the copper slots, and against the slots' position and turn for the
others.

## Slots turned past a half turn: `specctra_slot_turns`

The manifest records a slot's direction from 0 up to 180 degrees.

- `H1` at `(95, 40)` mm: a `1.4 x 0.7` mm slot on no copper layer, its pad turned 200
  degrees (20 degrees as a direction);
- `H2` on the bottom at `(120, 45)` mm, turned 30 degrees before the flip: a `0.7 x 1.4`
  mm slot on no copper layer, its pad turned 200 degrees (110 degrees as a direction in
  the image).

## Boards that are refused

Each has one connector, `J1`, whose pad 2 is an oval `1.2 x 1.75` mm with a round
`(drill 0.75)`, and whose pad 1 has:

- `specctra_slot_equals_copper_x.kicad_pcb`: a `1.2 x 1.75` mm rectangle with
  `(drill oval 1.2 0.6)`, as wide as its copper;
- `specctra_slot_equals_copper_y.kicad_pcb`: the same rectangle with
  `(drill oval 0.75 1.75)`, as long as its copper;
- `specctra_round_drill_equals_copper.kicad_pcb`: the round `(drill 1.2)`, as wide as the
  copper;
- `specctra_offset_leaves_hole_x.kicad_pcb`: a round `(drill 0.75 (offset 0.3 0))`, whose
  copper no longer covers the hole along x;
- `specctra_offset_leaves_hole_y.kicad_pcb`: `(drill oval 0.6 1 (offset 0 0.4))`, along y;
- `specctra_offset_leaves_hole_circle.kicad_pcb`: a `1.6` mm circle with a round
  `(drill 0.6 (offset 0.45 0.45))`: inside the circle's bounding box, 136 um outside the
  circle;
- `specctra_offset_leaves_slot_circle.kicad_pcb`: a `1.6` mm circle with
  `(drill oval 0.4 1.2 (offset 0.5 0))`, whose end leaves the circle by 40 um;
- `specctra_custom_offset_leaves_hole.kicad_pcb`: a custom pad whose anchor is a `1.6` mm
  circle (under a polygon of `3 x 1` mm), with the same `(drill 0.6 (offset 0.45 0.45))`,
  which leaves the anchor circle by 136 um; pad 2 is 5 mm from it.

Two boards have one non-plated hole of `H1` instead, at `(90, 45)` mm:

- `specctra_slot_copper_around.kicad_pcb`: a `1 x 2` mm oval hole under a `1.4 x 2.4` mm
  pad on the copper layers;
- `specctra_hole_copper_one_axis.kicad_pcb`: a round `(drill 1.7)` under a `1.7 x 2.2` mm
  oval pad on the copper layers, beyond the hole along y only.

## Sessions

The Freerouting used is a build from the source at tag `v2.6.0` (`aa7d6c0a`) with its
analytics, update check, MCP WebSocket endpoint and Google Sheets API-key lookup left out,
and nothing in its router, board or Specctra code changed; the release jar was not run.

Each session is the output of Freerouting 2.6.0 (`-mp 20`), unedited, with 0 unrouted and
0 clearance violations. The build's jar has SHA-256
`71491e71ab8b08d11f31bc5ec8358b038ee3a645f70c952658ee015abd230828`, with OpenJDK 25.0.5.1
(Ubuntu build 25.0.5.1+2-1-24.04.1-Ubuntu):

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  -de <name>.dsn -do <name>.freerouting-2.6.0.ses -mp 20
```

The tests read the committed sessions and do not route, so the build matters only to
regenerating them.

- `specctra_slotted_pads`, `specctra_pad_offsets` and `specctra_custom_drills`, each
  `.native-kicad-10.freerouting-2.6.0.ses`, for the native DSNs of those boards;
  `specctra_offset_cases` and `specctra_offset_rect_fraction` have none, their native
  DSNs being adopted in unit tests only;
- `specctra_padstack_drills.native-kicad-10.freerouting-2.6.0.ses` for the native DSN of
  `specctra_padstack_drills.kicad_pcb` (see its README), whose two headers share one
  padstack per shape;
- `specctra_slotted_holes.freerouting-2.6.0.ses` for Copperpour's own DSN of
  `specctra_slotted_holes.kicad_pcb` (track width 0.25 mm, clearance 0.2 mm), whose
  slots are `path` keep-outs (the Rust export of the board with the rules of the library
  tests, its DSN named `specctra_slotted_holes.rust.dsn` for the run); the session was
  written as `specctra_slotted_holes.rust.freerouting-2.6.0.ses` and is kept under the
  board's name. Freerouting logged no warning about the keep-outs. The straight route of
  the resistors, 21.15 mm, is 23.97 mm with 4 bends here: both nets go round the slot of
  `H1` on the line, and from the session their wires pass 0.202 mm (y = 51.577 mm) and
  0.208 mm (y = 48.417 mm) from the keep-out's edge at its centre, for a rule of 0.2 mm
  (`wire centre to the spine's end - 0.75 mm - 0.125 mm`). Freerouting reads a
  two-corner `path` as the octagon around its ends grown by half the width
  (`PolygonPath.java:106-120` at `v2.6.0`), the bounding octagon's diagonals moved out by
  `sqrt2` times the distance (`IntOctagon.java:302-319`), which contains the stadium.

| File | SHA-256 |
|---|---|
| `specctra_slotted_pads.generate.py` | `c4f1508af5a588c6883119954e815a33e9afc89ad4bc04224983da736096846a` |
| `specctra_slotted_pads.kicad_pcb` | `742d684ab1b228dc3a063fae6f32a5fc62eb1da5165a61aeb9ff91119d1623ea` |
| `specctra_slotted_pads.native-kicad-10.dsn` | `d498319bd3c8b5055779453dbc116a77367e66eed046e39b851d4686baab0ff0` |
| `specctra_pad_offsets.kicad_pcb` | `6c3a371e81e2939db4822f64c70e814619966076128ef797c2719cda4b16e66f` |
| `specctra_pad_offsets.native-kicad-10.dsn` | `0e05c7fc6fb564a6cc09281f5dbd535b09c1794bc981378558a4e4f15cc50787` |
| `specctra_slotted_holes.kicad_pcb` | `ed53c59290effef768a47ac62a3d2bbfc924067ce0b9e3d3a85617e2e0b89e1e` |
| `specctra_slotted_holes.native-kicad-10.dsn` | `fa45edea66b9391f3fe14ab91d1059c6cfb1005a3154ce9ee4653b4eee86e3db` |
| `specctra_slot_turns.kicad_pcb` | `c2f5f402eecc0652b365461111b31aacc795bb7fe527b613df220d5dc45390ad` |
| `specctra_offset_cases.kicad_pcb` | `b7be37ed92967203a83fad9dabe5febb72480b25c08aef2a0ca1c801ebe76418` |
| `specctra_offset_cases.native-kicad-10.dsn` | `2a857e52aaffdc9883e1a47cc306a6939c288e0f539e4e2334901b4028d7fd1d` |
| `specctra_offset_rect_fraction.kicad_pcb` | `41ea479c600f0c6be2074bc7fdbddb2b8acd52c5c0f2e489b70a6c30cc7eb3a1` |
| `specctra_offset_rect_fraction.native-kicad-10.dsn` | `66cb0af06f4df4bb2d9ad8393636167b6576976eb99956a1006f64380b62ac47` |
| `specctra_custom_drills.kicad_pcb` | `b77e7c35c0925bc93b26906df8151f49ae9e3436ba278821950bf331c18ff242` |
| `specctra_custom_drills.native-kicad-10.dsn` | `db1d298e3c32eff76cab06a41d4244c2926b25ae887b1dd1d89f5c4bf9fa5e60` |
| `specctra_slotted_pads.native-kicad-10.freerouting-2.6.0.ses` | `ca9b6becd46175a51120c75cdd0ce441e8e83ae5814b82e9e382741c2f5de26d` |
| `specctra_pad_offsets.native-kicad-10.freerouting-2.6.0.ses` | `0ada996e5418f7c2e0ac5b2313ca5932060e604021345de1f51b9c9af17930db` |
| `specctra_custom_drills.native-kicad-10.freerouting-2.6.0.ses` | `26781204075fe7a3f34e542484348b9db5513eda755b80aa4408458868bee95c` |
| `specctra_padstack_drills.native-kicad-10.freerouting-2.6.0.ses` | `1d8f698176c5fcf7f2a2db2146fa27bae6e37cf0dd456f1629e7c50cffa704d7` |
| `specctra_slotted_holes.freerouting-2.6.0.ses` | `86e718769b53e1292d89609fc92fd506d0c4512165a41c295337cbc74365f58d` |
| `specctra_slot_equals_copper_x.kicad_pcb` | `0a8bbe9f8e7bb3d96d4407d3be28f2cbd24c7ce03b19cd40bf0fefc8ac54b437` |
| `specctra_slot_equals_copper_y.kicad_pcb` | `b6ec214f258a064d5c32b919350c4b7de429fd7bef1c4a5b0f9d88733c2f6c0b` |
| `specctra_round_drill_equals_copper.kicad_pcb` | `769dbb7d0c43b3dbf3add9d6629606507655269a54dbb42ad5e136055841625c` |
| `specctra_offset_leaves_hole_x.kicad_pcb` | `755fbd78d78be5dd95077198c0a4cfb91a1e063c2aa3b8aabae568012bd08b9b` |
| `specctra_offset_leaves_hole_y.kicad_pcb` | `dbafbd768edbecd791a5a7c74d102e3d1c444301013756c97cf7b9300461fa1a` |
| `specctra_offset_leaves_hole_circle.kicad_pcb` | `19ca0e3d04e00021be3fb8ba8eac26f18159216d393f3f94cbd1c6bb696fc38b` |
| `specctra_offset_leaves_slot_circle.kicad_pcb` | `ad26b1ec0f23d1d187296213b624b9bfd00dff1e23dc83d3f7549f22db0e66e3` |
| `specctra_custom_offset_leaves_hole.kicad_pcb` | `fe8d1bf7ec5cca96ee1931b21e61ea3800e391928eb5722a21777be3bd2cf628` |
| `specctra_slot_copper_around.kicad_pcb` | `0fa1715ba13981290ac37228565aff5729e6b4235e283e5e75cab10225dede50` |
| `specctra_hole_copper_one_axis.kicad_pcb` | `cb263c6a855a851e94c8ac93f2e7a22c66df44b09a917a7b5b6b1fae8a57b17f` |
