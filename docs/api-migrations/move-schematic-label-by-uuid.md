### Move one saved schematic label by UUID (minor release)

Load `sch_hierarchy` and call `move_schematic_label` with `schematic`, the label's
`uuid` from `list_schematic_labels`, and absolute `x` and `y` coordinates in mm.
The result includes the UUID, the saved `x` and `y`, and `moved`. A destination
that rounds to the current position returns `moved: false` without rewriting the
file. A move carries attached fields without changing the label's other
settings. It does not move wires or preserve connections automatically.

`list_schematic_labels` now reports `shape` when a global or hierarchical label
has one saved. Local labels still omit `shape`. The existing
`move_labels_by_offset` still moves all labels matching a net name.
