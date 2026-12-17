### `check_board_page_fit` checks the saved board against its drawing sheet (minor release)

Pass `board`, the path to a `.kicad_pcb`, to this read-only `pcb_export` tool.
Save first: `sources` and `source_evidence` describe the saved board and exclude
unsaved editor changes. `get_board_extents` and `set_board_page` keep their
existing behaviour.

`drawing_sheet` identifies the built-in sheet or the worksheet selected by
`pcbnew.page_layout_descr_file` in the sibling `.kicad_pro`. The built-in
sheet has 10 mm margins and a 2 mm band. For a custom sheet the check reads
the setup margins, repeated frame and rectangle marked `rect around the title
block`. See `drawing_area_unavailable` if it cannot establish that geometry.
An absent project selects the built-in sheet. A project path that does not
resolve to a regular file leaves the drawing sheet unknown.

`findings` lists the Edge.Cuts box and individual item boxes that extend past
the inner frame or enter the title block. Touching a boundary is allowed.
`outline_bbox_mm` includes the stroke of board and footprint Edge.Cuts shapes.
`measured_items_bbox_mm` encloses all measured items, including overhangs.
Boxes use `[left, top, right, bottom]` in mm. `plotted_paper_mm` gives the plotted
dimensions, rounded to whole mils. A box can overlap even when the ink does not.
Bézier boxes include the control points and can extend beyond the curve.

- `fits: false` means at least one measured box conflicts, even if other
  measurements are missing.
- `fits: true` requires complete coverage and no conflict.
- `fits: null` means no known conflict, but the check is incomplete. Inspect
  `outline_bbox_mm`, `drawing_area_unavailable`, `skipped_item_count` and
  `unmeasured_item_counts`. Unmeasured items include free text and visible
  footprint fields, footprint tables and board reference points. The check
  uses saved `get_board_extents` boxes and also measures public footprint
  graphics and text boxes on the four user annotation layers that KiCad
  excludes from the footprint box. Visible Reference and Value fields count
  as gaps even on private layers.

For `legacy_page` or `legacy_modules`, resave the project and board in KiCad
10. The check cannot verify a legacy drawing sheet or measure old modules.

For a complete non-fit, `suggestion` tries landscape ISO sizes A5 through A0
whose long and short sides are each at least the current length. It returns
the smallest one on which the combined items box clears the inner frame and
title block by at least 5 mm. `translation_mm` centres that box on the sheet,
rounded to whole millimetres for Move Exactly, positive right and down. The
check uses the rounded move. `suggestion` is `null` when the board fits,
coverage is incomplete or no such move was verified.
