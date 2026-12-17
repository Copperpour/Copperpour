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
smaller inset is refused as `invalid_argument`, as is a `spacing_mm` below the via
diameter. A neck narrower than twice the inset splits the path into several `loops`;
cut-outs get no fence of their own. When any Edge.Cuts chain does not close, KiCad
builds no board outline, so nothing is planned and `status` is `no_outline`.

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
planning again over an applied plan drops the positions its vias block instead of
reusing them. `gaps` lists the stretches between kept vias longer than `max_gap_mm`,
measured from where each via stands along the path.

`status` is `planned`, `already_stitched` (existing vias cover every position that
could take one), `nothing_placed`, `no_path` (no room for a path at the inset) or
`no_outline`. `outline` counts the closed outlines, the cut-outs and
`open_chain_count`, the chains of Edge.Cuts pieces that close no ring. `coverage` is
`partial`, with `gaps` naming `open_outline`, `open_path` (part of the inset path
does not close and is left out), `skipped_items`, `approximated_pads` or
`copper_text`, when those limit the answer. `plan` is `apply_copper`'s `vias` shape:
dry-run it with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, then `refill_zones` and `run_drc` with
`sync_live_board: true`. An empty plan has nothing to apply.

Other nets' zone fills are not obstacles, and `.kicad_dru` custom rules are not
evaluated.
