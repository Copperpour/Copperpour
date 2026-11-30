### Schematic layout scores count wire crossings and symbol clearance (minor release)

`compare_schematic_layout` adds two integer counts to `score`, `baseline_score`,
and `delta`: `undotted_wire_crossings` and `wire_symbol_clearance`. A rise in
either count means the layout cannot be `improved`, even if it uses less wire.

- `undotted_wire_crossings` counts intersections where two straight wire paths
  continue through the intersection without a junction dot. A T junction is
  not a crossing. Splitting a straight wire does not hide the crossing.
- `wire_symbol_clearance` counts pairs of saved wire segments and placed symbols
  where the wire centerline is less than **0.381 mm** (15 mil) from the body
  drawing's axis-aligned bounds, excluding pins and property text.
  Gaps at or above 0.381 mm pass. This readability threshold catches the
  0.254 mm near miss beside a grid-aligned resistor and leaves the 0.508 mm
  gap beside a grid-aligned capacitor body clear. It is not an electrical rule. Ordinary
  attachments to the symbol's pins are exempt. A wire drawn through a body
  can also count toward the existing `wire_overlap` term. When symbol bounds
  are unresolved, the clearance term is `null` and appears in `not_compared`.

`plan_schematic_cleanup` skips an edit that introduces either defect even if
the edit removes another occurrence. It can still shorten clear runs on
sheets with existing defects. `apply_schematic_cleanup` replans with the same
checks, so an older preview may produce a different or empty plan. Preview
again after upgrading if you need to know which steps will apply.

`preview_block_placement` and `exchange_schematic_wires_and_labels` also expose
both terms in their shared score reports. The new ordering can change layout
verdicts used by `preview_block_placement` and `autoplace_schematic_fields`.
For `rotate_schematic_component` with `autoplace_fields: true`, a turn that
adds a clearance violation can preview but will be refused when applied.
Consumers decoding a score object should accept both new keys.
