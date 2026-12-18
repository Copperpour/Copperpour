### `score_placement` reads legacy capacitor values (patch release)

When a footprint has no `Value` property, the decoupling check now reads
`fp_text value`. On boards saved by KiCad 7 or earlier, previously skipped capacitors
can now affect the score or appear in `unproven_decoupling_caps`. Rerun placement
scoring and review any plans that use it. No argument changes are needed.
