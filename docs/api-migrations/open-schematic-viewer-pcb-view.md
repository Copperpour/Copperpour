### `open_schematic_viewer` also shows the board (minor release)

Issue #2101. When a `.kicad_pcb` with the schematic's name is beside it, or is saved there
later, the viewer shows it on a PCB tab with toggles for its copper, silkscreen, mask and
Edge.Cuts layers, and refreshes it when it is saved. The new optional `board` argument
names another board. A `board` that does not exist is refused as `file_not_found`, and one
that is not a `.kicad_pcb` file as `invalid_argument`.

The response has a new `board` key: the path of the board shown, or `null` when there is
none yet. A viewer is reused for the same schematic and board. No existing call needs to
change.
