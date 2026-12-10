### `transform_pcb_items` keeps a board polygon's repeated closing point (patch release)

A board-level polygon, outside any footprint, whose last point repeats its first lost that
point when `transform_pcb_items` moved it (#1362). KiCad 10.0.8 sends such a polygon,
loaded from the board file, closed with every point, and drops the point when it receives
the polygon back closed. KiCad still moved the polygon, but the read-back held one point
fewer than the plan, so the tool reported `mutation_outcome_uncertain`, and a board saved
afterwards held the polygon without the point. The shape itself was the same.

`transform_pcb_items`, the only tool that sends a board-level graphic back to KiCad, now
sends each outline or hole whose last point repeats its first marked open, as footprints
are sent since #1326. KiCad keeps the point, and the saved board holds the same points as
before. The plan holds the same open outline, so such a move is `complete`, undoing a
batch after KiCad renets copper is proven rather than uncertain, and a transform that
moves nothing is still `unchanged`.
