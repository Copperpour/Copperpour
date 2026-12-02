### `compare_schematic_layout` can accept proven export-neutral library edits

Some embedded symbol changes that returned `blocked` can now receive a normal
layout verdict. The exceptions cover an unplaced pin move that preserves export
order, an equivalent spelling of an isolated unplaced numeric stack, and a
name change to an unused slot in a proven secondary alias. When the saved
inputs cannot establish an exception, the tool uses the exact metadata checks.
The response fields and arguments are unchanged.
