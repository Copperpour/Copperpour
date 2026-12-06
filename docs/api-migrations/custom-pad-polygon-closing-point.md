### Custom pad polygons keep a repeated closing point (patch release)

v0.19.0's
[fix for footprint polygons](../API_MIGRATIONS.md#footprint-polygons-keep-a-repeated-closing-point-in-placement-and-refreshes-patch-release)
now covers custom pads too (#1216). A custom pad's polygon primitive whose last point
repeats its first lost that point when the pad was read from the library, so the placed
footprint still differed from its library and KiCad's DRC reported
`lib_footprint_mismatch`. Of KiCad 10.0.8's stock footprints,
`Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm` has four such pads. The primitive is
now read from the library or board with every point and sent open, as footprint graphics
are, by the same tools, and their replies carry the same
`lib_footprint_mismatch_until_reopen` diagnostic. Save the board, reopen it, then run DRC.

`update_footprints_from_library` compares such a pad's outline as one loop: open with every
point as sent, closed with every point after a reopen, and closed without the repeated
point when placed before this release. It plans no change for any of them. Use KiCad's
Update Footprints from Library to restore the point on an older placement.

`get_footprint_info` now lists the repeated point in that pad's `custom_shape`. A
`custom_shape` given to `create_footprint` or `edit_footprint_pad` still drops it, as
`set_footprint_graphics` does for footprint graphics.
