### `compare_schematic_layout` ignores the saved order of differently named sheet pins (patch release)

The layout comparison now matches a hierarchical sheet pin by its sheet and
name, not by its place in the sheet's saved pin list. A parent sheet whose
differently named pins are only listed in a different order, for example
after a pin was deleted and re-imported, no longer returns `blocked` with
"the move changes which pins the sheet places". Pins that share a name are
still matched in their saved order. When pin connectivity can be compared,
a sheet whose pin names differ between the two snapshots still returns that
reason. The response fields and arguments are unchanged.
