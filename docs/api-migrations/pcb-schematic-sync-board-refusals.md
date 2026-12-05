### `update_pcb_from_schematic` types its board and unready-editor refusals (minor release)

These refusals keep `isError: true`, `status: "conflict"`, the
`preflight_conflict` diagnostic and `outcome.status: "failed"` with
whole-request retry. They now also carry `error`, and `recovery` where one
applies; branch on `error.kind`:

- KiCad answers `AS_BUSY` (a modal dialog, an interactive tool or a zone
  fill holds the editor) or `AS_NOT_READY` (KiCad is still starting) to the
  board binding, a planning read or `BeginCommit`: `plan_blocked` with
  `operation: "update_pcb_from_schematic"`, `reasons` holding the diagnostic,
  and `recovery.mutation_outcome: "none"` with `recovery.evidence.status`
  naming KiCad's status. No edit was sent. Let KiCad finish and run the
  request again. After a refused `BeginCommit`, an apply can reuse its plan
  revision unless the board or schematic changed meanwhile, in which case the
  sync refuses it as stale.
- No live KiCad holds the board and this server has not seen it live (KiCad
  unreachable, or KiCad answers without the requested board):
  `editor_unavailable` with `editor: "pcb"`. Open the board in the PCB Editor
  and retry. The sync still never edits the saved board.
- The board gate's other expected refusals keep the gate's own `error` and
  `recovery`, as other board tools return them: for example
  `unsafe_file_fallback` for a board this server saw live that KiCad no
  longer serves, or `ambiguous_target` and `ambiguous_open_board` when KiCad's
  open documents do not resolve to one board. The diagnostic is the gate's
  message; it used to be the gate's whole JSON response as text.

These refusals are not queued as issue reports. An `AS_BUSY` reply inside
the commit, after `BeginCommit` was accepted, still leaves the outcome
uncertain, as before. Other pre-edit failures keep their current shape and
stay reportable as `handler_error`: a lost, malformed or rejected reply to
the binding or a planning read with any other status, a `BeginCommit`
rejection with another status, a `BeginCommit` that cannot reach KiCad, and
a failure to build the items to send.
