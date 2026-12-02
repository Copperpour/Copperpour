### Schematic net and component analysis returns typed errors (minor release)

- `get_net_connections` returns `malformed_file` if the pin geometry of a
  placed symbol cannot be resolved. `error.path` names the saved sheet and
  `error.reason` explains why the tool cannot report a complete pin list.
  Check the symbol definitions in that sheet and retry.
- `get_connected_items` and `get_component_nets` return `stale_target` when
  the requested reference is absent from the saved sheet. `error.target`
  names the component, and `error.reason` retains the diagnostic and any
  sibling-sheet hint. Pass the sheet that contains the component, or correct
  the reference.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. These are read-only calls. Successful results are unchanged.
Served `find_orphan_items` calls already return `invalid_argument` for a
nonpositive or nonnumeric `tolerance`. The direct handler now matches that
behavior; a nonnumeric value no longer falls back to the default.
