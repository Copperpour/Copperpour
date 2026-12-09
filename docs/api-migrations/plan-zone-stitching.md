### New `plan_zone_stitching` proposes stitching for cut-off pour islands (minor release)

Load `pcb_copper` for the new read-only `plan_zone_stitching` tool. Give
`board` and optionally `net` (default `GND`), `via_diameter_mm` and
`via_drill_mm` (default: the net's net class, or KiCad's Default class when the
board has no `.kicad_pro`) and `board_source` (`auto`, `live` or `saved`).

It reads the net's zone fills on every copper layer and joins the pieces
through the net's pads, vias and tracks, so `group_count` counts conductors,
not polygons. A via joins fill only on layers where KiCad gives it copper: a
via that removes unconnected layers is bare on a layer unless a track, pad or
via of the net joins it there or a zone reaches its hole (KiCad's own rule,
read from the saved file's `zone_layer_connections` or asked of the live
board). The main group has the largest total fill area; every other
group holding fill is reported in `islands`, each with its layers, area,
bounding box, pieces, pads, vias, `isolation` and a `proposal` of kind `via`,
`track_and_via` or `unresolved` (with `reason`). `status` is `connected`,
`islands_found`, `no_zones`, `zones_unfilled` or `no_fill`.

`coverage.status` is `complete`, or `partial` with `coverage.gaps` naming
`unfilled_zones`, `skipped_items`, `approximated_pads` or `copper_text`. Read
`connected` beside it: an unfilled zone was not checked. `copper_text` is
there when the plan adds copper on a board with text, text boxes, dimensions
or visible footprint fields on a copper layer: their extent is KiCad's font
layout, which the plan does not reproduce, so `not_checked` counts them and
`run_drc` checks them.

Proposed vias keep the project's clearances, hole clearance (from the new
drill to other nets' copper, and from the new copper to their drills) and
hole to hole, keep `min_copper_edge_clearance` from the board edge, and stay
out of rule areas that keep vias out, board-level or a footprint's. Copper
graphic shapes of another net or none (lines, arcs, circles, rectangles and
polygons on a copper layer, board-level or a footprint's, saved and live) are
other copper to vias and fallback tracks: the outline at its stroke width, and
a filled shape's inside. Netless copper keeps the Default class's clearance.
A shape that does not read (a Bézier curve) is a skipped item. Clearance
to an existing via uses its diameter on each layer, and to an arc track is
measured to the arc. A pad whose pad stack differs by layer is read per layer.
A fallback track is at least the board's `min_track_width`, starts on the
pad's land on that layer, and keeps `min_copper_edge_clearance` from the board
edge and cutouts (`Edge.Cuts`, footprints' included). `rules` reports
`min_track_width_mm` and `copper_edge_clearance_mm`.

`plan` holds `tracks` and `vias` in `apply_copper`'s argument shape. Nothing
is written. Load `pcb_export` (for `refill_zones`) and `verification` (for
`run_drc`) beside `pcb_copper` before you start. If the layout changed since
the plan, or `board_source: saved` read a file without KiCad's unsaved edits,
plan again with `board_source: live`: the `apply_copper` dry run checks nets
and layers, not that a pad is still where the plan found it. Then dry-run the
plan with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, run `refill_zones`, then run
`run_drc` with `sync_live_board: true` to verify that the islands joined. An
empty plan (a connected net, or one whose islands are all `unresolved`) has
nothing to apply, and `apply_copper` refuses it: read `coverage` and each
island's reason instead. `apply_copper` and `refill_zones` change the board
KiCad holds, not the saved file, and without `sync_live_board` `run_drc`
checks the saved file. Other nets' zone fills and `.kicad_dru` custom rules are not
evaluated, and `not_checked` lists what else the proposal did not check.

Refusals, all before any result:

- `file_not_found`: the board path does not resolve.
- `invalid_argument`: the board path is not a regular file, `net` is empty or
  not on the board, a via size is not above 0 and at most 25 mm, a given via
  drill is not smaller than the via on the nanometre, a via is below the
  board's `min_through_hole_diameter`, `min_via_diameter` or
  `min_via_annular_width` (the reason names the rule), or `board_source` is
  unknown.
- `malformed_file`, with `path` and `reason`: the board or its `.kicad_pro` is
  not UTF-8 or does not parse, or the `.kicad_pro` root is not an object.
- `plan_blocked`: the net class's own via size breaks one of those rules.
  Fix the class or the board minimums, or pass both sizes.
- `editor_unavailable`: `board_source` is `live` and KiCad cannot serve the
  board. The saved file is not substituted.
