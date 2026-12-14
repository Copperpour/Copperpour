### `set_placed_footprint_models` types busy KiCad and out-of-range indexes (patch release)

After it has identified the board, `set_placed_footprint_models` returned the
generic `handler_error` when KiCad answered `AS_BUSY` (a dialog, interactive tool
or zone fill holds the editor) or `AS_NOT_READY` to one of its board or footprint
reads, or to the edit itself when a fresh readback then showed the footprint
unchanged (#1468). It now returns `error.kind: "editor_unavailable"`, the kind it
already used when KiCad refused the board lookup, with `recovery` naming the
status, `mutation_outcome: "none"` and `retry_safe: true`. Do what
`recovery.retry_prerequisites` says, then retry. An edit whose readback cannot
show either the old or the requested model list is still
`mutation_outcome_uncertain`.

A `replace` or `remove` whose `model_index` is not below the footprint's number
of 3D models now returns `invalid_argument` naming `model_index` instead of
`handler_error`. It is refused after the revision check and before any edit is
sent. Inspect again and pass an index from the returned `models` list, or use
`append`.

Other failures and successful responses are unchanged.
