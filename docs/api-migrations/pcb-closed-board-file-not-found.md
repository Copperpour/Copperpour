### Closed-board PCB placement tools return `file_not_found` for a missing board (minor release)

When no live KiCad holds the board open and the requested `.kicad_pcb` path does not
exist, `move_component`, `rotate_component`, `set_component_placements`,
`flip_component`, `place_component`, `place_decoupling_caps`,
`refine_placement_force_directed`, and `repeat_layout` now return a structured
`file_not_found` error (`error.kind = "file_not_found"`, `error.path`,
`error.absolute_path`) instead of a generic `handler_error`.

`place_component` on a malformed closed board now also returns `malformed_file`
(`error.kind = "malformed_file"`, `error.path`, `error.reason`) through the same
closed-board boundary, matching `move_component` and its siblings.

These refusals happen before any write and leave the filesystem untouched. Callers can
branch on `error.kind == "file_not_found"` to verify the board path and retry safely.
