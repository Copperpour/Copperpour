### Tools reading KiCad files return `malformed_file` for non-UTF-8 input (minor release)

When a target KiCad file contains non-UTF-8 bytes, the following tools now return a
structured `malformed_file` refusal (`error.kind = "malformed_file"`, `error.path`,
`error.reason`) instead of a generic `handler_error`:

- Symbol library tools: `set_symbol_properties`, `set_symbol_graphics`,
  `add_symbol_pin`, `edit_symbol_pin`, `edit_symbol_pins`, `delete_symbol_pin`, and
  `rename_symbol` (for `.kicad_sym`).
- Footprint and 3D model tools: `set_footprint_graphics`, `set_footprint_metadata`,
  `set_footprint_models`, and `create_3d_model` (for `.kicad_mod`).
- Schematic tools: `annotate_schematic` (for `.kicad_sch`).
- Saved-board placement, clearance, and board-edit tools: `score_placement`,
  `get_placement_overview`, `check_clearance`, `add_mounting_hole`, `move_component`,
  `rotate_component`, `set_component_placements`, `flip_component`, `place_component`,
  and `repeat_layout` (for `.kicad_pcb`).
- Custom DRC rules tools: `set_custom_rule`, `delete_custom_rule`, and
  `list_custom_rules` (for the sibling `.kicad_dru`).

Existing `file_not_found` behavior for missing files (and absent-file handling in
`set_custom_rule` and `list_custom_rules`) is unchanged. These refusals happen before
any write and leave files on disk untouched. Callers can branch on
`error.kind == "malformed_file"`, find and re-encode the invalid bytes as UTF-8, and
retry. Note that resaving the file in KiCad silently drops text KiCad cannot decode
(for example, a title block holding a non-UTF-8 byte), so check what a KiCad resave
removed before retrying.
