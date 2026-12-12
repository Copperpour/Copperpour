### `query_traces` and `query_vias` type busy and not-ready KiCad refusals (minor release)

When KiCad answers `AS_BUSY` (an interactive tool, modal dialog, or zone refill holds the
PCB editor) or `AS_NOT_READY` (KiCad is still starting or blocked by a startup dialog) to
board binding or item reads, `query_traces` and `query_vias` now return
`editor_unavailable` (`error.editor: "pcb"`) with read-only recovery guidance
(`recovery.mutation_outcome: "none"`, `recovery.retry_safe: true`,
`recovery.evidence.status` set to `"AS_BUSY"` or `"AS_NOT_READY"`, and `recovery.cause`
set to `"kicad_api_rejection"` or `"kicad_not_ready"`), instead of a generic
`handler_error` with `mutation_outcome: "unknown"`. These expected refusals are no longer
captured as issue reports. The typed binding refusal holds when discovery finds a single
candidate editor. When discovery finds several candidate editors and one answers
`AS_BUSY` or `AS_NOT_READY` during binding, the existing `ambiguous_open_board` refusal
remains unchanged, because the busy candidate cannot be ruled out as the board holder.

Unexpected KiCad rejections (such as `AS_BAD_REQUEST`) still return `handler_error` and
continue to be captured for diagnostics.

`query_traces` also now queries tracks against the already-bound open board document
rather than issuing a second `GetOpenDocuments` request, and rejects non-string `net_name`
or `layer` filter arguments with `invalid_argument` on direct calls to match `query_vias`.

Callers should handle `editor_unavailable` on `query_traces` and `query_vias` by waiting
for KiCad to finish starting or completing any active dialog or zone fill, then retrying
the read.
