### `update_pcb_from_schematic` stages additions in bounded columns and refuses out-of-range staging (patch release)

`update_pcb_from_schematic` staged every footprint it adds in one column below
the board's top edge. A large import ran past the 2147.483647 mm KiCad's 32-bit
board coordinates hold, and KiCad moved those footprints by 2^32 nm onto other
parts while the apply reported them added (#1199).

Additions now fill columns to the right of the board. A column ends at the
board's height or the side of the square the additions fill, whichever is
taller; if any part would then lie past the limit, columns run to the limit
instead. A part taller than a column gets a column of its own. Each footprint's
whole box (pads, drawings including the courtyard, field anchors and reference
points) gets its own slot, 5 mm from its neighbours. Staged positions, and
therefore `plan_revision`, differ from plans computed before this change; apply
already requires a fresh dry run.

A plan in which a staged footprint would still reach past ±2147.483637 mm
(Copperpour's guard, 10 nm inside KiCad's limit), such as one for a board drawn
near the limit, is refused in the dry run and the apply alike, and no PCB change
is sent. The response is `isError: true` with `error.kind: "plan_blocked"`,
keeps `status: "conflict"`, and has one `staging_out_of_range` diagnostic per
such footprint; `error.reasons` repeats their messages, and `message` counts
them. A file written for `output` holds the same response. Move the board toward
the origin or add fewer parts at a time.
