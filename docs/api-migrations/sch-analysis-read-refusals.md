### Schematic analysis tools type missing and malformed sheet errors (minor release)

`list_schematic_wires`, `list_schematic_nets`, `list_schematic_labels`,
`get_net_connections`, `get_net_connectivity`, `get_pin_connections`,
`get_pin_net_name`, `get_component_nets`, `get_net_components`,
`trace_from_point`, `find_orphan_items`, `find_shorted_nets`,
`find_single_pin_nets`, `get_connected_items`, and `check_schematic_overlaps`
no longer return generic `handler_error` when the requested path is missing
or points to a malformed schematic or a directory:

- Missing schematic files return `file_not_found` with `error.path` and
  `error.absolute_path`. Check the path and retry.
- Non-UTF-8 files, truncated or syntactically invalid S-expressions, and
  documents whose root expression is not `(kicad_sch ...)` return
  `malformed_file` with `error.path` and a bounded `error.reason`. Repair the
  file or pass a valid `.kicad_sch` sheet and retry.
- A directory passed as `schematic` returns `invalid_argument` with
  `error.field = "schematic"` and a reason that names the directory. Pass the
  path to a saved `.kicad_sch` file and retry.
- Other I/O or lock failures are classified as before.

`list_schematic_wires` now uses the same S-expression wire extractor as the
other schematic analysis tools: non-standard `(wire (start ...) (end ...))`
blocks (which `kicad-cli 10.0.8` does not load) are listed, and malformed
`(wire ...)` blocks with fewer than two valid `(xy ...)` endpoints are
skipped rather than listed with `(0, 0)` coordinates.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. These are read-only tools; successful responses for valid KiCad
schematics are unchanged.
