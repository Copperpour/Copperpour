### New tool `render_board_png` (minor release)

Issue #2100. `render_board_png` in `pcb_export` draws chosen layers of a saved board to a
PNG, where `get_board_2d_view` is a 3-D view from the top:

```json
{ "board": "amp.kicad_pcb", "side": "back", "reference": "U3", "inline": true }
```

- `layers` are drawn in the order given. Without them, `side` picks the copper, mask and
  silkscreen of the front or the back, with Edge.Cuts. The back is drawn as the board
  looks from there, left and right exchanged.
- `region`, `{x_min, y_min, x_max, y_max}` in board mm, draws that part at `width_px`, and
  `reference` one footprint with 2 mm around it. The default is the whole board with every
  plotted item. A region grows to hold whole any stroke-font text at least half inside it,
  and the response's `region` is the rectangle drawn.
- The colours are KiCad's built-in theme on its dark canvas, whatever theme the user set;
  `monochrome` draws black on white.

The picture comes from the saved file, and the response says so as the other `kicad-cli`
exports do. KiCad itself may create `<board>.kicad_prl` beside the board, as it does for
`get_board_2d_view`. None of these writes a PNG:

- `invalid_argument`: a region under 1 mm or wholly outside the box around the outline
  and the plotted items, a picture over 8192 px tall at `width_px`, a `reference` the
  board does not have, an `output` that names a KiCad file.
- `ambiguous_target`: a `reference` several footprints share, with their KIIDs, one of
  which `kiid` then takes. If the KIIDs do not tell them apart, it is `invalid_argument`
  and a `region` can be drawn. `stale_target`: a `kiid` that is no footprint with it.
- `conflict`: a board saved during the plot.
