### Net class patterns such as `GND?*` name the nets KiCad names (patch release)

KiCad reads a net class pattern both as a wildcard and as a regular expression, and its
regex library refuses one that repeats a repeat, such as `D???` or `GND?*`, so only the
wildcard reading counts. Copperpour also read it as an expression, which can name nets
KiCad does not: `GND?*` took `GND` itself into the class.

`get_placement_overview`, `plan_routed_board_import` and
`move_schematic_objects_between_sheets` now read such a pattern as a wildcard only.
No argument or response key changes.
