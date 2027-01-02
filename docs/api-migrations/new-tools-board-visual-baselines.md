### New tools `set_board_visual_baseline` and `compare_board_visual_baseline` (minor release)

Issue #2100. They keep a render of a saved board and report how far a later one is from
it, as `set_visual_baseline` and `compare_visual_baseline` do for a sheet:

```json
{ "board": "amp.kicad_pcb", "side": "back", "layers": ["In2.Cu", "Edge.Cuts"] }
```

- Each `side` has one baseline, `<board file name>.<side>.png` and `.json` in the
  project's `.copperpour/baselines/`. `layers` are those of `render_board_png`.
- A compare draws the layers, the region and the width the baseline recorded. Its fields
  are those of `compare_visual_baseline`, with `side`, `layers`, `region`, `width_px`,
  `outside_region`, and `sources` and `source_evidence` as `render_board_png` has them.
- `outside_region` is true when the outline or a plotted item now lies outside the
  baseline's region. The status is then `DRIFT` whatever the pixels say.
- Zone fills are compared as saved, so a refill after an edit is part of the drift.
