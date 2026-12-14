### `save_project` refusals are typed, and an acknowledged save is verified (patch release)

`save_project` returned the generic `handler_error` when KiCad could not be
asked to save the board or refused the save (#1467). These expected refusals now
return a typed error with `recovery` guidance, and no bug report is captured:

- KiCad's IPC endpoint cannot be reached (for example nothing is listening, no
  address is configured, or the operating system refused this account access):
  `editor_unavailable`. Start KiCad with its API enabled, fix the configured
  address, or run Copperpour under the same account as KiCad, and retry.
- KiCad answers that no PCB editor is open at the endpoint, for example with
  only the Project Manager or the Schematic Editor open: `editor_unavailable`
  with `recovery.cause: "no_pcb_editor_at_endpoint"`. Open the board in
  KiCad's PCB Editor and retry. `save_project` saves only the board, not
  schematics.
- The open board has no file name yet (a new board never saved in KiCad):
  `ambiguous_open_board`. Save it once in KiCad under a file name, then retry.
- KiCad answers `AS_BUSY` (a dialog, an interactive tool or a zone fill holds
  the editor) or `AS_NOT_READY` (KiCad is still starting): `editor_unavailable`
  with KiCad's status in `recovery.evidence.status`, and
  `recovery.cause: "kicad_not_ready"` for `AS_NOT_READY`. KiCad gives these
  before it handles the request, so the board was not saved; clear the cause
  and retry. Any other KiCad error status stays a reportable `handler_error`.

KiCad also acknowledges a save whose write failed, for example when the file is
not writable, and shows its own error dialog. `save_project` now checks the
saved file against the open board after an acknowledged save too, as it already
did after a lost reply: the call succeeds only when Copperpour reads back a
saved file that matches the open board. Otherwise it returns
`mutation_outcome_uncertain` with the board's path; compare the board in KiCad
with the file before saving again. This adds a readback of the open board to
every save.

A lost or unreadable reply to the board lookup before the save still returns a
reportable `handler_error`. Successful responses are unchanged.
