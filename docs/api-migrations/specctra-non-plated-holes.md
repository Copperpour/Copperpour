### The Specctra round trip accepts non-plated holes (minor release)

`export_specctra_dsn` no longer refuses a footprint with a non-plated hole
(`np_thru_hole`), such as the centre and locating-peg holes of a key switch,
a stabilizer's holes, or a stock mounting hole. These used to fail with
`footprint contains an unnumbered pad` or `pad <ref>-<number> has type
'np_thru_hole'`. Each hole is written in its footprint's image as
`(keepout "" (circle signal <diameter> <x> <y>))`: a keep-out on every signal
layer. As in KiCad's own exporter, the diameter is the drill plus twice the
board's minimum hole clearance (`min_hole_clearance` in the project file,
KiCad's 0.25 mm default when the file or key is absent). The router keeps its
own clearance from the circle, so its routes keep the hole clearance KiCad's DRC
checks. A `min_hole_clearance` that is not a non-negative number refuses the
export. A footprint made only of holes,
such as `MountingHole_3.2mm_M3`, now exports as an image with no pins instead
of failing with `footprint '<reference>' has no pads`.

A hole is still refused when it is not a plain round keep-out:
- an oval drill;
- a drill offset or shape offset;
- copper around a non-plated hole (a pad larger than its drill on a copper
  layer).

The reverse manifest moves to schema 6. Each component lists its holes in the
new `holes` array (`{"pad_number", "pad_uuid", "x_nm", "y_nm", "drill_um"}`).
`pad_number` may be empty. The position is the hole's place in the image, in
nanometres with Specctra's Y-up axis. A component without holes omits the
array. `apply_specctra_ses` and `plan_specctra_ses_import` compare that list
with the live board's and refuse the session when a hole was added, removed,
moved or resized since the export. They still read a schema 1 to 5 manifest,
which never records a hole.
