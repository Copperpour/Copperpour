### Live board tools refuse a busy or not-ready KiCad as `plan_blocked` (minor release)

Issue #1282. When KiCad answers `AS_BUSY` (a dialog, an interactive tool or a
zone fill holds the PCB editor) or `AS_NOT_READY` (KiCad is still starting)
before it accepted any change in the call, the paths below return
`plan_blocked` without capturing an issue report. Previously these paths
could return a generic or uncertain IPC error, or `editor_unavailable`
during board lookup.

- The board write gate's callers, such as `move_component`,
  `set_component_placements` and `add_board_text`, including the gate's board
  lookup. The message starts with `The <item> was not written:` and ends with
  `The board file was not modified.` `error.operation` is the tool for callers
  that name it and the item (such as `zone`) for the others.
- Tools whose failures use the shared IPC result, such as `move_via`,
  `delete_via`, `add_via` and `route_trace`, and reads through it.
  `error.operation` is `live_board_request`. This also covers `edit_component`,
  `find_component`, `get_component_list`, `list_board_footprint_graphics`,
  `edit_board_footprint_graphic`, `delete_component` and `duplicate_component`.
- `edit_board_text`, `edit_footprint_field`, `plan_specctra_ses_import` and
  `apply_specctra_ses` use their tool names as `error.operation`.
  `set_footprint_field_style` uses its tool name for live edit refusals and
  `live_only` board lookup. When saved-file fallback is allowed, its board
  lookup goes through the write gate and uses `footprint field style`.
- `list_board_texts` and `list_footprint_fields` use their tool names for
  refusals of reads after binding. They still return `editor_unavailable`
  if KiCad refuses the board lookup.
- `refill_zones` uses `refill_zones`; `run_drc` and `get_drc_violations` with
  `sync_live_board` use `synchronize_drc_source`.
- Text writes, `edit_component`, `set_pad_net` and `set_teardrop_settings`
  keep an explicit refusal of the transaction if the readback also fails,
  provided no commit opened or KiCad confirmed the drop. When rollback
  cannot be confirmed, inspect the board before retrying.
- `update_pcb_from_schematic` when KiCad refuses a command of its commit and
  acknowledges the drop. Its message starts with `KiCad is busy (AS_BUSY), so
  the sync was not applied:`, and the plan revision stays current.

For tools that use the shared IPC refusal, the reason starts
with `KiCad is busy (AS_BUSY), so nothing was applied:` or the `AS_NOT_READY`
equivalent and ends with what to do before retrying. `recovery` has
`mutation_outcome: "none"`, `retry_safe: true`, and `evidence` with KiCad's
`status` and `message`.

A busy or not-ready answer after KiCad accepted a change in the call (a command
outside a commit, or a published commit) is still reported, mostly as
`handler_error`. Its message now ends by naming the command KiCad refused and the
change it had accepted. KiCad's status moves from `recovery.evidence.status`
into that message, `recovery.cause` is `unknown` instead of
`kicad_api_rejection`, and the board write gate words it `The live <item>
failed:` instead of `KiCAD rejected the <item> over IPC:`. Inspect the board
before retrying.

Existing typed refusals keep their kind and wording: `add_zone` and its alias
`add_copper_pour` after board lookup, `update_footprints_from_library`,
`update_pcb_from_schematic`'s board lookup and planning reads, `query_traces`,
`query_vias`, and refusals of checks Copperpour could not complete inside the
board write gate. `add_zone` and `add_copper_pour` now also return
`plan_blocked` if the starting editor refuses board lookup with `AS_NOT_READY`.

`save_project` (#1539) and `set_placed_footprint_models` (#1530) already type
these refusals on `main`. Both retain `editor_unavailable` for busy or not-ready
refusals; clients should handle them separately from `plan_blocked`.

If `move_via` cannot verify an acknowledged move, the existing
`ipc_outcome_unknown` response still identifies the via and directs the caller
to inspect the board before retrying. Copperpour now captures it for issue
reporting when capture is enabled.
