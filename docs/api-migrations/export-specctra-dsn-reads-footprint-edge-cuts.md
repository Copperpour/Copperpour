### `export_specctra_dsn` builds its boundary from every `Edge.Cuts` shape (minor release)

The Rust writer took its boundary only from the board's own `Edge.Cuts` lines and arcs,
so a board whose outline a footprint draws, such as a card edge connector's tongue, a
board outlined by a rectangle, a circle, a polygon or a curve, or a board with a hole in
it, was refused although KiCad exports it. It now builds the boundary as KiCad does
(`BOARD::GetBoardPolygonOutlines` at KiCad 10.0.8): every `Edge.Cuts` line, arc,
rectangle, circle, polygon and Bézier curve of the board and of its footprints, placed
where KiCad places them, is chained end to end. Curves are flattened within the project's
`max_error`, read from the saved `.kicad_pro` only when a curve is drawn; a
polygon's own arcs are walked at 1 µm, as KiCad walks them, whatever `max_error`
is. A footprint's loop that has a pad outside it, or a footprint that draws more
than one outline, is a hole, as in KiCad, and so is a loop inside the outline. Each
hole is written as a `(keepout "" (polygon signal 0 ...))` ahead of the rule-area
keep-outs, as KiCad's exporter writes it; the strict session import is unchanged and takes
a session for such a board. The manifest's `supported_profile.outline` now reads "one
closed loop of Edge.Cuts shapes, with curves flattened within board max_error, and the
loops inside it as keep-outs".

A board that was accepted can now export a different DSN, and what to do about it:

- The footprints' `Edge.Cuts` shapes are now read, where they were passed over, and
  chained with the board's own. A footprint's closed loop inside the outline, which was
  ignored, is now a keep-out, whether a pad lies outside it (KiCad's cut-out) or not, and
  a footprint's loop with no pad outside it round the board's own outline is now the
  outline, the board's loop a keep-out. Check that each loop is meant; take a loop off
  `Edge.Cuts` to leave it out.
- Ends 0.01 mm or less apart now join where they were refused. A chain closes on a gap of
  up to and including 0.01 mm, and two shapes link across a gap strictly under it. A
  coordinate that sat on a half micrometre can round to the next micrometre. Nothing to
  do; a board that exported chains the same.
- Which curve vertices are written can differ from KiCad's. Every vertex stays within
  `max_error` of the curve, as before for arcs. Nothing to do.

A board that was exported can now be refused, and what to do about it. Each is a board
whose own `Edge.Cuts` are lines and arcs that close in one loop: any other was refused
before, whatever its footprints draw.

- An outline of the board's own lines and arcs that crosses itself, such as a bow tie of
  four lines, or touches itself away from a vertex, was exported as drawn and is now a
  plain error: KiCad writes the board's bounding box for the bow tie. Redraw the outline.
- A footprint's `Edge.Cuts` shapes that do not close, beside a closed board, are now an
  open outline and are refused, where they were ignored. Close them, or take them off
  `Edge.Cuts`: KiCad would draw the board's bounding box for this board.
- A footprint's closed `Edge.Cuts` loop that crosses or touches the board's outline or
  another loop, its own footprint's included, or that holds the footprint's pads and lies
  clear outside the outline, a second outline, was ignored and is now `plan_blocked`. Set
  `native_bridge_mode` to `prefer` or `require` to have KiCad's own exporter write the
  board.
- Every other refusal of this note that a footprint's shapes meet, as they were passed
  over: a footprint's loop that crosses or touches itself, has fewer than three distinct
  points or no area, or has a curve beyond the writer's limits is a plain error, and so is
  a cut-out round the board's whole outline, which leaves no outline; a footprint's loop
  through a vertex twice or with an edge under the DSN's micrometre is `plan_blocked`.
  Fix the footprint, or for a `plan_blocked` one set `native_bridge_mode` to `prefer` or
  `require`.
- A footprint that draws `Edge.Cuts` and is placed by `(transform ...)`, which KiCad
  10.0.8 does not write, had its shapes ignored and is now a plain error, as nothing at
  10.0.8 shows how such a placement turns them. Place the footprint by `(at ...)`, or take
  its shapes off `Edge.Cuts`.
- A footprint's closed `Edge.Cuts` loop with a pad the writer cannot place against it (a
  trapezoid or another shape it does not draw, or a padstack that is not `normal`), and no
  pad outside it, is now `plan_blocked`. A copper pad of these kinds was refused before as
  well; a pad on no copper layer, or the shape of a non-plated hole's pad, was not
  checked, and the loop was ignored.
  Set `native_bridge_mode` to `prefer` or `require`.

What the writer refuses follows what KiCad's own export writes for the board.

- Where KiCad writes only the bounding box of the `Edge.Cuts` shapes in place of the
  board, the refusal is a plain error: an outline that is open (as it was) or crosses or
  touches itself, a loop of fewer than three points or of no area. The native exporter
  (`native_bridge_mode` `prefer` or `require`) would write that box, not the board, so fix
  the outline. A footprint that draws `Edge.Cuts` with a `(transform ...)` placement,
  which KiCad 10.0.8 does not write, or a rectangle in a footprint turned off the right
  angles, which KiCad never saves, is a plain error too.
- Where KiCad builds the board's outline and the writer cannot match it, the refusal is
  `plan_blocked`, which `native_bridge_mode` `prefer` or `require` can take over: set one
  of them to have KiCad's own exporter write the board. These are more than one outline
  (KiCad writes a boundary path for each; the writer's boundary holds one), a loop that
  crosses or touches another (KiCad cuts them with polygon boolean operations the writer
  lacks), an outline through one vertex twice, an edge shorter than the DSN's micrometre,
  and a footprint's closed loop with a pad it cannot place against the loop (a trapezoid
  or another shape it does not draw, or a padstack that is not `normal`).

Four refusals changed kind, all plain errors reported as `handler_error` before and
`plan_blocked` now: a board with more than one outline, loops that cross or touch (they
were "more than one loop", or "vertex ... has degree 4, expected 2" at a shared vertex),
an outline through one vertex twice (it was "vertex ... has degree 4, expected 2"), and a
line under the DSN's micrometre in an outline of three points or more, or an arc under
it. A caller
that read the plain error as "fix the board" should offer `prefer` or `require` for them.
A line of no length in a chain was refused and is now dropped, as KiCad drops it.
`native_bridge_mode` is unchanged: only the Rust writer reads the outline.
