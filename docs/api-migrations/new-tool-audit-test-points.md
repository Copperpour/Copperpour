### New tool `audit_test_points` (minor release)

`audit_test_points`, in the `design_review` toolset, reports which nets that board
bring-up needs have a test point on the saved board, which have none, and the side each
test point can be probed from.

- Required nets are those its `groups` recognise (`power`, `reset`, `debug`; all three by
  default) and those named in `nets`, where `*` and `?` are wildcards. Each says in
  `required_by` which pin or name made it required. A net named as ground, and one with
  neither a power input or output pin nor one of the usual words in a pin's name or its
  own, is required only when named.
- A reset or debug pin that has another use too, such as `~{RESET}/PB5`, is left to the
  caller: `coverage` lists its net when that has no test point. A flash memory's reset on
  a data pin, and a reset or debug pin tied to a rail or to ground, are passed over.
- Test points are found by reference (`TP*`), by footprint name (KiCad's test points, pin
  headers and sockets, IDC headers and Tag-Connect pads) or by KiCad's test point pad
  property. `reference_patterns` and `footprint_patterns` each replace their default, and
  `field_patterns` adds footprints by a field.
- A pad counts only where its copper is on an outer layer and that side's solder mask is
  open.
- `status` is `missing`, `covered`, or `incomplete` when none is missing but `coverage`
  names what could not be checked. Whether copper joins a test point to its net is for
  `run_drc`.

`audit_power_rails` still checks for test points in the schematic. No existing tool
changes.
