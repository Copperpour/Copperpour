### Apply a reviewed schematic split (minor release)

`sch_hierarchy` adds `apply_schematic_split`. It stages selected circuit objects
for an existing direct child, cuts the specified crossing wires, and connects
matching parent sheet pins and child hierarchical labels. The designer chooses
each port and explicitly keeps the scope of existing global nets.

Dry run is the default. Both dry run and apply need `kicad-cli` to compare the
uncut project with the finished hierarchy. Apply requires the exact `plan_revision`
from the dry run as `expected_plan_revision`. It updates the same-named PCB in
the transfer journal when the PCB changes can be verified; otherwise it refuses.

`plan_schematic_split` remains a read-only report. Its revision identifies the
sheet it read and cannot authorize a split. The ordinary cross-sheet move still
refuses connections that cross its selection boundary. See
[cross-sheet transfer](../CROSS_SHEET_TRANSFER.md#splitting-a-circuit-behind-sheet-pins)
for the split arguments, preview and recovery.
