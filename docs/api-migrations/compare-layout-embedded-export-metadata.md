### Block changed embedded export metadata in `compare_schematic_layout` (patch release)

The layout comparison now returns `blocked` when a retained symbol changes its
embedded Description, `ki_keywords`, or `ki_fp_filters`, or when a selected pin
alternate changes the pin's function or electrical type. The reasons name the
symbol and the changed field or pin. Embedded metadata is separate from the
placed Description and Footprint fields, which are still compared.

An unused alternate does not change the pin's export metadata. Drawing edits and
pin text styling are still evaluated as layout changes when the other checks
pass. The tool reads only the two saved sheet files and does not run KiCad or
write either input.
