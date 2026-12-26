### Schematic tools measure only the placed symbol body style (patch release)

`check_schematic_overlaps`, `check_placement`, `get_schematic_layout`,
`autoplace_schematic_fields`, `add_power_symbol`, `batch_add_power_symbol`,
`preview_block_placement`, `apply_template`, and tools that reuse overlap findings
(such as `compare_schematic_layout` and `apply_schematic_cleanup`) previously measured
placed symbols using the drawings and pins of all body styles defined on the library
symbol. They now measure only the placed body style, matching what KiCad draws. Parts
without an explicit body style default to style 1, legacy `(convert 2)` maps to style 2,
and a part whose placed style has no drawings or pins in its library symbol is treated
as not measurable instead of measuring other styles.

Parts with a single body style, including multi-unit parts, produce the same results as
before. In KiCad's stock libraries, alternate body styles differ by at most about 0.02
mm, so this change mainly affects custom or imported symbols whose body styles differ in
size. For multi-style parts, tools that place or edit from these measurements, such as
`add_power_symbol`, `batch_add_power_symbol`, `apply_template`,
`autoplace_schematic_fields` (when applying approvals), tools with
`autoplace_fields: true` (`add_schematic_component`, `batch_place_components`,
`rotate_schematic_component`), and `apply_schematic_cleanup`, can now save different
positions, orientations, or edits. Arguments, reply keys, refusal kinds, and how files
are written are unchanged.

No caller changes are needed unless you compare against stored outputs from earlier
versions for multi-style parts.
