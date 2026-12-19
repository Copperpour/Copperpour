### `repair_corrupted_footprints` mirrors back-side repairs (patch release)

`repair_corrupted_footprints` previously rebuilt a back-side (`B.Cu`) footprint with its
library pads and drawing shapes left on front layers, and refused back-side footprints
whose library pads carried extra metadata such as drill offsets or custom pad stacks.

It now mirrors back-side library pads (including pad metadata and custom pad stacks
trimmed and remapped to the board's copper layer stack) and drawing shapes onto back
layers inside one checked KiCad undo commit, reusing the same mirroring helpers as
`update_footprints_from_library`. Both prior back-side refusals (pad metadata and copper
graphics with an open solder mask) are removed.
A back-side library pad layer list or drawing shape referencing an inner copper layer
that the board lacks (outside a custom pad stack, which is trimmed to the board's
copper layers) now returns `status: "conflict"` with `unsupported_library_footprint`.

Post-commit readback now checks that the footprint stays on its original layer as well as
phantom-pad and drawing-shape counts, returning `mutation_outcome_uncertain` on readback
failure or mismatch. Plan revisions change for back-side repairs because their repaired
items now carry mirrored back-side pads and shapes; rerun the dry run before applying.
