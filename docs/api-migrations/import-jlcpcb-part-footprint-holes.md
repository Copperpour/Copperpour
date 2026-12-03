### `import_jlcpcb_part` preserves standalone footprint holes (patch release)

Standalone EasyEDA footprint `HOLE` records now produce unnumbered KiCad
`np_thru_hole` pads. The drill diameter comes from twice the saved radius.
Drawing circles at the same centers do not create drills. A `HOLE` record
without a usable center or a positive diameter is skipped.

The holes are mechanical. They do not change the courtyard sides, so an SMD
part keeps a front courtyard only, as before. A package whose only parseable
records are holes still returns `plan_blocked`.

Reimport an affected part to update its project footprint library. If the
footprint is already on a PCB, refresh the placed footprint from the library.
