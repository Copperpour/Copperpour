### `replace_board_outline` reads the outline from a DXF file (minor release)

Issue #2058. `replace_board_outline` takes `dxf` in place of `contours`:

```json
{
  "board": "panel.kicad_pcb",
  "dxf": { "path": "plate.dxf", "layer": "OUTLINE", "origin": { "x": 100, "y": 100 } }
}
```

- Read are the `LINE`, `ARC`, `CIRCLE` and `LWPOLYLINE` entities (bulges included) of
  an ASCII DXF file's model space, on `layer` when it is given. Any other entity there
  is refused by type and count: splines, ellipses, and an `INSERT` whose block draws
  there.
- The unit comes from the file's `$INSUNITS`. When the file gives none, `units` (`in`,
  `ft`, `mm`, `cm`, `m`, `mils` or `um`) is required; one that contradicts the file is
  refused.
- Ends at one point are joined, then ends no more than `join_tolerance_mm` apart
  (default 0.01). An end that could join two others is refused.
- `origin` is where the drawing's (0, 0) lands on the board, (0, 0) by default. The
  drawing's y axis points up and the board's down, so the outline looks as drawn.

The dry run, `plan_revision`, checks and readback are those of `contours`. The reply
gains `dxf`: `units`, `skipped_paper_space_count` and `largest_gap_closed_mm`.

`contours` is no longer required by the schema. A call with neither or both is refused
as `invalid_argument` on `contours`; calls that give `contours` are unchanged.
