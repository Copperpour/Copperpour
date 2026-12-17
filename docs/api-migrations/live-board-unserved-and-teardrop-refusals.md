### Typed unserved-editor and teardrop unready refusals (minor release)

Issue #1567. When KiCad answers board discovery (`GetOpenDocuments`) without serving a
PCB editor (`AS_UNHANDLED` — for example, only the project manager or schematic editor
is running) or without implementing board discovery (`AS_UNIMPLEMENTED`), the live
board tools below now return `editor_unavailable` (`error.editor: "pcb"`) with
`recovery.mutation_outcome: "none"` and `recovery.retry_safe: false`, without capturing
an issue report. Previously, these tools returned `handler_error`.

- `pcb_components`: `get_component_list`, `find_component`,
  `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`,
  `duplicate_component`, `edit_component`, `place_component_array`, and
  `align_components`.
- `pcb_routing`: `delete_trace`, `modify_trace`, `plan_specctra_ses_import`, and
  `apply_specctra_ses`.

On `AS_UNHANDLED`, `recovery.cause` is `"no_pcb_editor_at_endpoint"` (the
`place_component_array`, `align_components`, `plan_specctra_ses_import`, and
`apply_specctra_ses` tools previously flattened this to `"unknown"`). Open the
requested board in KiCad's PCB Editor (or call `open_board`) before retrying. On
`AS_UNIMPLEMENTED`, `recovery.cause` is `"unknown"`; verify the running KiCad version
and open editors at the IPC endpoint before retrying.

Additionally, `get_teardrop_settings` and `set_teardrop_settings` now return
`plan_blocked` (`recovery.mutation_outcome: "none"`, `recovery.retry_safe: true`, no
issue report) instead of `unsupported_capability` when KiCad answers `AS_BUSY` or
`AS_NOT_READY` to the version check (`GetVersion`). When `set_teardrop_settings` has
no settings changes to commit and `refill_zones` is `true`, an `AS_BUSY` or
`AS_NOT_READY` refusal of `RefillZones` now also returns `plan_blocked` instead of
`mutation_outcome_uncertain`. Wait for the dialog, interactive tool, zone fill, or
starting editor to finish before retrying.
