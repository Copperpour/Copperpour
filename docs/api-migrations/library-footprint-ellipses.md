### Library footprint tools read KiCad 11's ellipses (patch release)

KiCad 11 can draw ellipses and elliptical arcs in a footprint (`fp_ellipse`,
`fp_ellipse_arc`). Three tools that read a library `.kicad_mod` left them out without
saying so. No argument or response key changes, but the answers for such footprints do:

- `get_footprint_info` reports `has_courtyard: true` when the courtyard is drawn with
  them. It reported `false`.
- `create_3d_model` with `body.footprint_path` refuses an outline that has one with
  `invalid_argument`, as it does circles and arcs, and writes no file. It sized the body
  from the other shapes on F.Fab, or from the courtyard when there were none. Pass
  `width_mm` and `length_mm` for these footprints.
- `upgrade_library` counts them when it compares a footprint with its upgraded copy. An
  upgrade that loses one, or moves it to another layer, is now reported in `differences`
  and refused with `plan_blocked`.
