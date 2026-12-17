### `score_placement` accepts explicit decoupling associations (minor release)

To check a capacitor against a particular IC supply pin, pass for example:

```json
{
  "board": "example.kicad_pcb",
  "decoupling_associations": [
    {"capacitor_reference": "C1", "ic_reference": "U1", "pin_number": "17"}
  ]
}
```

Use the pin's pad number as a string. The caller identifies the supply pin.
The scorer checks that the capacitor has a pad on that pin's non-ground net.
It does not infer a supply pin from its name or proximity.

Each capacitor may appear once. Use unique `C` and `U` references and the
existing capacitor families: 100 nF, 1 µF or 10 µF with limits of 2.5, 5 or
10 mm respectively. An invalid association refuses the whole call, even for
a capacitor outside `references` or `sheet_name`. Resolve duplicate board
references before retrying an `ambiguous_target` refusal.

For each selected, explicitly associated capacitor, the `decoupling_associations`
result adds `pin_number`. `distance_mm` measures between pad anchors on the
shared net, using the shortest distance if a terminal has several pads.
The scorer compares that distance to the inclusive limit at nanometre
precision, then displays it to three decimal places in millimetres.
Neither the eight-reference limit nor the connector exemption applies to these
pairs. Omit the list or pass `[]` for the previous behavior. Unlisted capacitors
keep the automatic checks and result fields.
