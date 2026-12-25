### Tools read KiCad 11's ellipses on saved boards (patch release)

KiCad 11 can draw ellipses and elliptical arcs (`gr_ellipse`, `gr_ellipse_arc`, and
`fp_ellipse`, `fp_ellipse_arc` in footprints). Tools that read a saved board skipped
them, most without saying so. No argument or response key changes, but the answers for
such boards do:

- `get_board_extents` and `check_board_page_fit` measure them.
- `score_placement`, the other placement tools, `estimate_cost` and
  `generate_jlcpcb_order_link` take them as outline edges. An outline with an ellipse is
  `unproven`, as one with an arc is. Placement tools also read elliptical courtyards.
- `plan_edge_stitching` and `plan_zone_stitching` follow them instead of listing them in
  `skipped_items`, and count an ellipse in a custom pad as its copper.
- `replace_board_outline` deletes the board's own ellipses on Edge.Cuts with the rest of
  the outline, and counts footprints' in `footprint_edge_cuts_count`. It left the board's
  under the new outline.
- `delete_graphics` matches them on a saved board, as the kind `shape`, which they
  already had on an open board. A call that filters by `layer` alone now deletes them.
- `export_specctra_dsn` with `native_bridge_mode: "disable"` refuses an outline that has
  one with `plan_blocked`. An elliptical cut-out was left out of the DSN.

`flip_component` on a closed board still refuses a footprint with an item it cannot
mirror (an ellipse, a Bézier curve, a text box, a rule area, a custom, trapezoid,
chamfered or offset pad, a padstack, or a 3D model a flip would move) and leaves the file
unchanged. The error is now `plan_blocked` instead of `malformed_file`, as the file is
valid. Callers that match on `malformed_file` for this case should match on
`plan_blocked`; flipping the footprint in KiCad works.
