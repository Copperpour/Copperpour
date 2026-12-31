### `set_design_rules` accepts `min_through_hole_diameter` (minor release)

Issue #2114. `set_design_rules` now accepts `min_through_hole_diameter` (0 to 25 mm)
alongside `min_via_drill` for KiCad's "Minimum drill size" rule (called "Minimum through
hole" in KiCad 9) in `.kicad_pro`. `min_via_drill` keeps working as before, and `rules`
in both `set_design_rules` and `get_design_rules` still returns `min_via_drill`.

Passing both arguments with the same value succeeds. Passing them with different values
returns `invalid_argument` on `min_through_hole_diameter` without writing the project
file. The `min_via_drill` description now names KiCad's setting and states that it
covers via and pad holes except microvias, and that DRC reports smaller holes as
`drill_out_of_range`.
