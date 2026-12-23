# Note overlap fixture

`note_overlap_kicad10.kicad_sch` puts free-text notes over a label, a resistor, another
note and two wires, beside four controls that must stay clean, so the notes in
`check_schematic_overlaps` can be checked.

## Provenance

Drawn by tool calls, not by hand: `create_schematic`, then `add_schematic_text`,
`add_schematic_net_label`, `add_wire` and `add_schematic_component` (`Device:R` from KiCad
10.0.8's stock library). Then resaved with `kicad-cli sch upgrade --force` (KiCad 10.0.8);
a second resave leaves it byte for byte unchanged. All text is 1.27 mm and every note is
justified left bottom.

## Cases

The figures are the ink in KiCad 10.0.8's plot, in mm: the vertices of each
`<g class="stroked-text">` path widened by half the 0.1524 mm stroke.

```text
kicad-cli sch export svg --exclude-drawing-sheet -o . note_overlap_kicad10.kicad_sch
```

| Note line | x | y |
|---|---|---|
| `Over a label` | 51.0659–62.7691 | 49.0403–50.4627 |
| `Across a resistor` | 122.0649–138.4249 | 49.6753–51.0977 |
| `First note` | 51.1263–60.0477 | 74.4403–75.8627 |
| `Second note` | 57.4159–68.9980 | 74.4403–75.8627 |
| `Upper line` | 122.2463–131.8329 | 72.3957–74.2415 |
| `Lower line` | 122.2463–131.7120 | 74.4403–75.8627 |
| `A long first line` | 50.9449–66.2161 | 97.7957–99.6415 |
| `Short` | 51.0659–55.8748 | 99.8403–101.2627 |
| `Above a wire` | 122.0649–134.1915 | 99.8403–101.2627 |
| `Above a frame` | 50.9449–64.7042 | 124.2753–125.6977 |
| `A longer first line` | 122.0649–139.2109 | 123.1957–125.0415 |
| `End` | 122.2463–125.2410 | 125.2403–126.6627 |
| `Beside it` | 129.8663–138.1226 | 125.2403–126.6627 |

| Note | Other item | Expected |
|---|---|---|
| `Over a label` | the text of `NET_A`, x 58.7463–63.9787, y 48.9410–50.4844 | `text_overlap` |
| `Across a resistor` | `R1`: its Reference, x 128.2653–129.6877, y 49.7257–51.8134; its Value, x 126.2333–127.6557, y 49.2420–52.3576; its body | three `text_overlap`s |
| `First note` | `Second note` | `text_overlap` |
| `Upper line\nLower line` | the wire along y = 74.93 | `wire_note_overlap` with the second line's box |
| `Upper line\nLower line` | the wire down x = 124.46 | `wire_note_overlap` with the box of both lines |
| `A long first line\nShort` | the text of `NET_B`, x 58.7463–64.0391, y 99.7410–101.2844, right of `Short` and below the first line | clean, though it overlaps the box around both lines |
| `A longer first line\nEnd` | `Beside it`, right of `End` and below the first line | clean, for the same reason |
| `Above a wire` | the wire along y = 101.6 | clean |
| `Above a frame` | the outline of the global label `NET_C_GLOBAL`, its top line drawn at y = 125.7296 with the stroke reaching 125.6534 | clean: the note meets the stroke, not the line, as for `text_overlap` between labels |
