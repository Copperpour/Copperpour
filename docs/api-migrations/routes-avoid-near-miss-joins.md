### `connect_pins`, `batch_connect_pins` and `add_schematic_connection` avoid near-miss joins (patch release)

`connect_pins`, `batch_connect_pins`, and `add_schematic_connection` now skip or refuse
candidate routes that would join another net in KiCad 11 through an undotted pin or wire
end on a wire (including within 0.0001 mm, on diagonal wires, or through a bare wire),
and no longer place junction dots on a T-junction of other wires lying beside the route.
When every candidate is blocked by such a KiCad 11 join, the `plan_blocked` refusal
includes a reason of the form `the <candidate> route would join <items> in KiCad 11,
which needs no junction dot`.

Existing callers need no change unless they compare drawn paths, junction lists, or
refusal messages for exact equality.
