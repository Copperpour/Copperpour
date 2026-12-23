### Placement tools report what a new part joined in `joined_pins` and `merged_nets` (minor release)

`add_schematic_component` and `batch_place_components` now say which pins of a new part
landed on something already on the sheet. A pin that lands on a wire, a label, a sheet
pin or another symbol's pin is listed in `joined_pins` with the net it is now on, in the
shape `get_component_nets` uses, for example:

```json
[{"pin": "1", "name": "", "x": 124.46, "y": 81.28, "net": "LED"}]
```

`net` is `null` where `get_component_nets` has no name for it. A pin of type
`no_connect` is not listed, as KiCad joins it to nothing. `add_schematic_component` puts
the array at the top level, and `batch_place_components` puts one in each `placed` entry.

Both tools also report `merged_nets`, as `add_power_symbol` does, when the placed symbols
join nets that labels or power symbols name differently.

Each key is omitted when there is nothing to report. Existing callers that do not inspect
them need no changes.
