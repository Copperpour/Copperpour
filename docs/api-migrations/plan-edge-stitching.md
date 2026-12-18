### New `plan_edge_stitching` proposes a via fence along the board edge (minor release)

Load `pcb_copper` for the new read-only `plan_edge_stitching` tool (#1600). Give
`board` and `spacing_mm`, and optionally `net` (default `GND`), `inset_mm`,
`via_diameter_mm` and `via_drill_mm` (default: the net's net class, as in
`plan_zone_stitching`), `max_shift_mm` (default 2), `max_gap_mm` (default twice
`spacing_mm`), `skip_existing` (default true) and `board_source` (`auto`, `live` or
`saved`).

The path runs `inset_mm` inside the board outline. The least accepted inset is the
board's copper to edge clearance plus the via radius plus 0.001 mm, since arcs are
drawn as chords within that; the default is that value rounded up to 0.01 mm. A
smaller inset is refused as `invalid_argument`, as is a `spacing_mm` below the least
distance planned vias keep apart: the via diameter plus the net's clearance (at least
the board's minimum), or the drill plus hole to hole if that is more. A neck narrower
than twice the inset splits the path into several `loops`; cut-outs get no fence of
their own. When any Edge.Cuts chain does not close or a ring
crosses itself, KiCad builds no board outline, so nothing is planned and `status` is
`no_outline`. When KiCad builds an outline this tool cannot model, from an Edge.Cuts
piece it cannot read (a Bézier curve) or with a cut-out across or touching the outline
(at a vertex or along a side; KiCad cuts it out of the board's edge), nothing is
planned either and `status` is `unsupported_outline`. A cut-out with a corner on a
corner of the outline joins the outline's chain of pieces, which then does not close:
`no_outline`.

Each loop gets round(length / `spacing_mm`) evenly spaced positions, at least one.
With `skip_existing` (the default), a through via of the net within half the spacing
of the path covers the position nearest to where it projects onto the path
(`existing`). A site for any other position keeps half the spacing from the planned
vias, and with `skip_existing` from the through vias of the net; it is checked as
`plan_zone_stitching` checks a proposed via, and must lie on the board. A blocked
position moves along the path up to `max_shift_mm` and less than half the step
between positions (each loop's `shift_limit_mm` says how far) (`shifted`, with
`blocked_by`), or is `dropped` with the item in
the way. Each planned via therefore projects back onto its own position: planning
again with `skip_existing: true` on a board with the plan applied adds nothing. With
`skip_existing: false`, existing vias cover no position and are only obstacles, so
planning again over an applied plan shifts the positions its vias block to a clear
site within the shift limit, or drops them, instead of reusing them. `gaps` lists
the stretches between kept vias longer than `max_gap_mm`, measured from where each
via stands along the path.

`status` is `planned`, `already_stitched` (existing vias cover every position that
could take one), `nothing_placed`, `no_path` (no room for a path at the inset),
`no_outline` or `unsupported_outline`. `outline` counts the closed outlines, the
cut-outs, `open_chain_count` (the chains of Edge.Cuts pieces that close no ring),
`self_crossing_count`, `crossing_pair_count` (pairs of rings that cross or touch each
other; the two are counted up to 100 in all) and `unreadable_piece_count`. Straight
pieces touch when they meet; a piece of an arc or circle touches another ring within the
project's `max_error` (KiCad's default 0.005 mm) plus its chords' error, because KiCad's
own polygon of the curve may stray that far: such rings are refused even where KiCad
would accept them. `coverage` is `partial`, with `gaps` naming `open_outline`,
`crossing_outline`, `open_path` (part of
the inset path does not close and is left out), `skipped_items`, `approximated_pads` or
`copper_text`, when those limit the answer. `plan` is `apply_copper`'s `vias` shape:
dry-run it with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, then `refill_zones` and `run_drc` with
`sync_live_board: true`. An empty plan has nothing to apply.

Refusals are those of `plan_zone_stitching`, and: `invalid_argument` for a
`spacing_mm` below that least distance, for one that gives more than 20000 positions
(the reason names a spacing that fits), and for a `via_drill_mm` that rounds to 0 nm;
`plan_blocked` when the net class's drill rounds to 0 nm or its via breaks the board
minimums, when the Edge.Cuts pieces are more than 50 m long in all or more than 20000
(an arc counts as its chords), when checking them for crossings takes more than
4000000 comparisons of nearby pieces, when the path takes more than 200000 pieces before
its loops are found (a smaller `inset_mm` takes fewer), when finding the paths inside all
outlines takes more than 4000000 comparisons of their pieces or more than 200000
crossings, and when the copper to edge
clearance puts the least inset beyond 100 mm (KiCad's Board Setup takes at most
25 mm); `malformed_file` for an Edge.Cuts point outside KiCad's coordinate range
(±2147.483647 mm).

Other nets' zone fills are not obstacles, and `.kicad_dru` custom rules are not
evaluated.
