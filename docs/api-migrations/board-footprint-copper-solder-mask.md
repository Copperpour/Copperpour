### Footprint copper with solder mask on the board (minor release)

A footprint whose copper graphics have their solder mask open (`(layers "F.Cu" "F.Mask")`,
or `B.Cu` / `B.Mask`, as `set_footprint_graphics` writes them) could not be put on a
board before: placing it, refreshing it from its library and flipping it on a closed
board refused the whole footprint, because such copper has no single `(layer …)`.

Now:

- `place_component`, `place_component_array`, `add_mounting_hole`, `duplicate_component`
  (which builds the copy from the library), `repair_corrupted_footprints` and
  `update_pcb_from_schematic` (for the footprints it adds) send each such shape with its
  mask, and with its own margin when it has one. KiCad's API carries the mask from KiCad
  10.0.7. On an older KiCad the footprint is placed with that copper but without the mask,
  and `not_carried` says so: "the solder mask openings on N copper graphics require KiCad
  10.0.7 or newer (connected KiCad is …)", or "the solder mask opening on 1 copper graphic
  requires …". A footprint that `update_pcb_from_schematic` added so keeps its library id,
  so a later sync does not restore the mask; on KiCad 10.0.7 or newer,
  `update_footprints_from_library` (or KiCad's Update Footprints from Library) does, as
  the sync's `not_carried` says.
- `place_component` on a closed board writes such copper with its mask and margin; on
  `B.Cu` each shape moves to the other side with its mask, as KiCad's flip does.
- `update_pcb_from_schematic` replaces a footprint with one that has such copper on
  KiCad 10.0.7 or newer. On an older KiCad the replacement is refused as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `update_footprints_from_library` takes such a footprint on KiCad 10.0.7 or newer. A
  changed mask or margin is a `graphics` change, and the update keeps the mask on the side
  the footprint is on. On an older KiCad the footprint is skipped as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `flip_component` on a closed board flips such copper with its mask and margin, as
  KiCad's flip does. A copper graphic with any other layer list is refused by name.
- `list_board_footprint_graphics` reports `solder_mask: true` on such copper, and
  `solder_mask_margin_mm` when it sets its own margin. KiCad reports the mask from 10.0.7,
  so an older KiCad lists the copper without it. A shape moved off F.Cu or B.Cu keeps
  KiCad's mask flag but opens no mask, and lists neither key.
- A library graphic that repeats its `layer`, `layers` or `solder_mask_margin` clause is
  refused by name by the tools above that read the library and by
  `set_footprint_graphics`, and `flip_component` on a closed board refuses a board
  graphic that repeats its `layer` or `layers`. KiCad never writes a repeat, and its
  parser would read the last clause where these tools read the first.

Known limit: `repair_corrupted_footprints` rebuilds a footprint on `B.Cu` with its pads
and graphics on the front layers. This predates this change and applies to every
footprint; it is tracked in #1657. Until it is fixed, the repair refuses a footprint on
`B.Cu` with copper whose solder mask is open as `unsupported_library_footprint`, so that
copper is not moved to the other side.
