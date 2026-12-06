### `update_footprints_from_library` types its board gate refusals (minor release)

When the board gate stops the update before it reads the board, the response
keeps `status: "conflict"`, the `preflight_conflict` diagnostic and
`outcome.status: "failed"` with whole-request retry, but is now an error
(`isError: true`). The diagnostic is the gate's message; it used to be the
gate's whole JSON response as text.

Expected refusals carry `error`, with `recovery` where one applies, and are
not queued as issue reports. Branch on `error.kind`:

- No live KiCad holds the board, this server has not seen it live and no
  KiCad lock file sits beside the board (KiCad unreachable, or KiCad answers
  without the requested board):
  `editor_unavailable` with `editor: "pcb"` and `reason` naming what was
  observed. Open the board in the PCB Editor and retry. The tool still never
  edits the saved board.
- KiCad answers `AS_BUSY` (a modal dialog, an interactive tool or a zone fill
  holds the editor) or `AS_NOT_READY` (KiCad is still starting) when asked
  for its open board: `plan_blocked` with
  `operation: "update_footprints_from_library"`, `reasons` holding the
  diagnostic, and `recovery.mutation_outcome: "none"` with
  `recovery.evidence.status` naming KiCad's status. Let KiCad finish and run
  the request again.
- Any other refusal the gate classifies keeps the gate's own `error` and
  `recovery`, as other board tools return them: for example
  `unsafe_file_fallback` for a board this server saw live that KiCad no
  longer serves, or for a board with a KiCad lock file beside it,
  `editor_unavailable` when KiCad runs with no PCB editor, or
  `ambiguous_target` and `ambiguous_open_board` when KiCad's open documents do
  not resolve to one board.

Two failures are unexpected and are now queued as issue reports, where before
they were not errors:

- KiCad rejects the request for its open board with an unclassified status,
  or answers it without a usable payload: `error.kind: "handler_error"` with
  the gate's `recovery`, except that `recovery.mutation_outcome` is `"none"`
  and `observed` and the diagnostic say the update never ran.
- KiCad's reply has an unknown outcome, such as a reply missing its status:
  no `error`. Read `diagnostics`, which says no edits were sent.

Refusals after the gate, from a planning read or `BeginCommit`, keep their
current shape.
