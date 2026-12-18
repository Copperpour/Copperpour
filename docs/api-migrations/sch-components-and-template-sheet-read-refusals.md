### Remaining `sch_components` tools and `apply_template` refuse unreadable sheets by kind (minor release)

`delete_schematic_component`, `edit_schematic_component`,
`move_schematic_component`, `rotate_schematic_component`,
`mirror_schematic_component`, `move_region`, `add_component_annotation`,
`group_components`, `replace_component`, `update_symbols_from_library`,
`reset_schematic_field_positions`, `get_schematic_component`,
`get_schematic_pin_locations`, `batch_get_schematic_pin_locations`, and
`apply_template` now refuse unreadable target sheets by error kind before any
write (#1454).

Except for `rotate_schematic_component` with `autoplace_fields: true` (noted
below), all of these tools now load through the shared staged sheet loader
already used by the component placers and `list_schematic_components`:

- A missing schematic returns `file_not_found` (with `error.path` and
  `error.absolute_path`); check the path and retry.
- A directory given as `schematic` returns `invalid_argument` naming the
  `schematic` field; pass a file instead.
- A schematic that is not valid UTF-8, fails S-expression or model parsing
  (with `error.reason` bounded to 200 characters), or is not a `(kicad_sch ...)`
  document returns `malformed_file` naming `error.path` and `error.reason`;
  restore or re-save a valid schematic and retry.
- When Copperpour's document lock directory cannot be prepared, the call
  returns `conflict` naming that directory; fix the directory or
  `COPPERPOUR_STATE_DIR` and retry.
- Permission denial or a Windows sharing violation when reading the sheet
  returns `file_not_found`. Check read permissions or close the program holding
  the file and retry. A non-directory path component still gives `handler_error`.

When `rotate_schematic_component` is called with `autoplace_fields: true`, it
keeps its preview source loader so revision checks still precede decoding. It
now returns `invalid_argument` on `schematic` for a directory; missing
files, permission errors, and non-directory path errors still return
`file_not_found`, preview S-expression parse failures still return
`malformed_file` via the preview parser, and preview calls do not acquire
the document lock.

Behavior changes from prior releases:

- `delete_schematic_component`, `edit_schematic_component`,
  `add_component_annotation`, `group_components`, and `replace_component`
  previously returned `handler_error` for missing, non-UTF-8, or directory
  paths, and `stale_target` for truncated or non-`(kicad_sch ...)` sheets.
  They now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `move_schematic_component`, `rotate_schematic_component` (with
  `autoplace_fields: false`), `mirror_schematic_component`,
  `get_schematic_component`, and `get_schematic_pin_locations` previously
  returned `handler_error` for missing, non-UTF-8, directory, and truncated
  sheets, and `stale_target` for parseable non-`(kicad_sch ...)` sheets. They
  now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `rotate_schematic_component` with `autoplace_fields: true` previously
  returned `file_not_found` for a directory; it now returns
  `invalid_argument`.
- `move_region`, `reset_schematic_field_positions`,
  `update_symbols_from_library`, `batch_get_schematic_pin_locations`, and
  `apply_template` previously accepted a parseable non-`(kicad_sch ...)` file
  (such as a `.kicad_pcb` board) as an empty schematic, which could cause
  `move_region` or `apply_template` to overwrite it. They now refuse as
  `malformed_file` before any write.
- `apply_template` previously returned `file_not_found` for a directory or a
  permission-denied schematic and `plan_blocked` for lock-stage failures. It now
  returns `invalid_argument` on `schematic` for a directory, `conflict` for an
  unpreparable lock directory, and `handler_error` for other lock failures.

Decode the MCP error JSON and branch on `error.kind` (using `message` for
display). Every refusal happens before any write and leaves the target sheet
byte-identical. Responses for valid schematics are unchanged.
