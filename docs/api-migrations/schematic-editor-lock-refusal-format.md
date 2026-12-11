### `connect_pins` and dispatch schematic editor-lock refusals match other schematic tools (patch release)

When KiCad's `~<name>.kicad_sch.lck` editor lock blocks a schematic write,
`connect_pins` and the schematic tools whose lock refusal is formatted at dispatch (for
example `add_schematic_connection`, `connect_to_net`, `add_wire`,
`add_schematic_net_label`, `move_schematic_component`, `edit_schematic_component`,
`set_schematic_title_block`, `rename_schematic_net_label`, `edit_sheet`,
`apply_schematic_cleanup` and `rename_project` when it hits a schematic lock) now use
the same `conflict` refusal formatter as `add_schematic_component`,
`batch_place_components`, `apply_template`, `batch_add_schematic_net_label` and
`annotate_schematic`'s writer path (#1310):

- `error.kind` stays `conflict` and `error.paths` stays a single-element array naming
  the locked schematic path, now formatted with `display_path` so ordinary Windows drive
  and UNC paths omit the `\\?\` verbatim prefix (paths Windows would reparse
  differently, such as over-`MAX_PATH` or reserved-device paths, keep their prefix).
- `message` now names both the KiCad lock file path and the refused tool, and
  distinguishes a lock path that could not be checked from one that is present.

Tools that report schematic locks under another contract (`delete_schematic_component`,
`fix_connectivity`, datasheet enrichment, `move_schematic_objects_between_sheets` and
hierarchy-scope `annotate_schematic` preflight) and board (`.kicad_pcb`)
`unsafe_file_fallback` refusals are unchanged. Callers handling `conflict` refusals can
keep matching `error.kind == "conflict"`; callers that detect KiCad editor locks
specifically from the message text (since `conflict` also covers revision and
transaction conflicts) should update from `"Schematic '...' has a KiCad editor lock."`
to `"KiCad's editor lock"`.
