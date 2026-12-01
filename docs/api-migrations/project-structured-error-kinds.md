### `rename_project` and `open_schematic_viewer` return structured errors (minor release)

Decode the MCP error text as JSON and match `error.kind`. Read `message` for a
human-readable diagnostic.

- `rename_project` returns `invalid_argument` with `field: "project"` when the path
  has no parent directory or usable filename stem. A destination collision detected
  during preflight returns `conflict` with the conflicting `paths`. If a planned
  project file fails to move and any earlier moves are successfully rolled back,
  the result is `plan_blocked` with `operation: "rename_project"` and the
  destination diagnostic in `reasons`.
- `open_schematic_viewer` returns `plan_blocked` with
  `operation: "open_schematic_viewer"` when path resolution fails for a reason
  other than absence, or when the service fails to start. The `reasons` array
  includes the schematic path and the diagnostic. A missing schematic continues
  to return `file_not_found` with `path` and `absolute_path`.
