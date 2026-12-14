# Six-layer board with power and mixed planes

`six_layer_power_planes_kicad10.kicad_pcb` is the board `estimate_cost` and
`validate_for_manufacturing` are tested against for their copper-layer count.

## Provenance

A minimal board was written by hand with this `(layers …)` table — six copper
layers of which only three are typed `signal`:

```
(0 "F.Cu" signal)
(4 "In1.Cu" power)
(6 "In2.Cu" signal)
(8 "In3.Cu" mixed)
(10 "In4.Cu" power)
(2 "B.Cu" signal)
```

plus the standard technical layers and a 30 × 20 mm rectangular outline. It was
then re-serialized by KiCad 10.0 on Windows with:

```text
kicad-cli pcb upgrade --force six_layer_power_planes_kicad10.kicad_pcb
```

so the committed bytes are pcbnew's own layout (`(generator "pcbnew")`,
`(version 20260206)`, tab-indented, CRLF, `legacy_teardrops`, `embedded_fonts`
and the rest of what KiCad adds). Nothing was edited after the resave.

## Why the kinds matter

The pre-#461 manufacturing tools counted copper by finding the substring
`signal)` in the file text. On this board that gives **3**; the `(layers …)`
table declares **6**. `get_board_info` already counted structurally and said 6,
so the three tools disagreed about the same file. The Jetson AGX Thor demo
shipped with KiCad 10 reproduces the same class with a single `jumper`-typed
layer (10 declared, 9 by substring); this fixture makes the gap unmissable.

## Tests using this fixture

`crates/copperpour-tools-fab/src/tools/manufacturing.rs`, module
`copper_layer_count_tests`.

`crates/copperpour-core/src/tools/board_layer_refusal_tests.rs` uses the board
as KiCad's own serialization to write into, and as the oracle for which layer
names KiCad accepts on a board item.

## Layer names KiCad loads on an item

One `(gr_text "LOGO" (at 10 10 0) (layer "<name>") …)` was inserted before the
board's closing paren, then loaded with KiCad 10.0.6:

```text
kicad-cli pcb export svg --layers F.SilkS,Edge.Cuts -o out.svg t.kicad_pcb
```

| `<name>` | KiCad 10.0.6 |
|---|---|
| `F.SilkS` | loads, plots |
| `F.Silk` | `Failed to load board: One or more items were found on undefined layers (F.Silk).` |
| `Not.A.Layer` | `Failed to load board: … undefined layers (Not.A.Layer).` |
| `B.SilkS`, `F.CrtYd`, `F.Adhes`, `Dwgs.User`, `Cmts.User`, `Eco1.User`, `Eco2.User`, `In1.Cu`, `User.1` | loads |
| `F.Silkscreen`, `B.Silkscreen`, `F.Courtyard`, `F.Adhesive`, `User.Drawings`, `User.Comments`, `User.Eco1`, `User.Eco2` | `Failed to load board: … undefined layers (<name>).` |
| `In01.Cu`, `In+1.Cu`, `User.01`, `User.+1` | `Failed to load board: … undefined layers (<name>).` |

The tests refuse `F.Silk`, `Not.A.Layer` and the numbers in the last row, and
still write `F.SilkS`. The display names in the row above it name a layer
Copperpour knows, so the tools accept them but write the canonical name
(`F.SilkS`, `Cmts.User`, `Dwgs.User`) instead (#99).

## Board-info source-policy regression (#468)

The served `board_info_source_tests` reuse these unchanged KiCad-resaved bytes.
KiCad 10.0.8 independently confirms the saved count with:

```sh
kicad-cli pcb export gerbers -o /tmp/board-info-gerbers/ six_layer_power_planes_kicad10.kicad_pcb
kicad-cli pcb export ipcd356 -o /tmp/board-info.ipc six_layer_power_planes_kicad10.kicad_pcb
```

| Observation | Expected result |
|---|---|
| Saved copper plots | 6: F.Cu, In1.Cu, In2.Cu, In3.Cu, In4.Cu, B.Cu |
| All enabled layer plots | 20 |
| Saved IPC-D-356 nets | 0 (header and terminator only, no net records) |
| IPC double (deliberately different from the saved board) | 2 copper layers, 3 real nets, title `Live title` |
| Each required live query returns AS_OK without a payload | Error naming the unavailable domain; no saved metadata substituted |
| Saved selection / board proven not open | Saved six-layer count with source evidence |
| Live paper settings | Saved A4, independently disclosed from live metadata |

The IPC double is deterministic protocol evidence, not a real-editor observation.
