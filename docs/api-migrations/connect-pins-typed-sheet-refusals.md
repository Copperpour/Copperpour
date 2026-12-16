### `connect_pins` sheet-read failures are typed refusals (patch release)

`connect_pins` now classifies its sheet read as `batch_connect_pins`,
`connect_to_net`, `connect_passthrough` and `add_schematic_connection` do
(#1516). A schematic that cannot be found returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path and
retry. A directory given as the schematic returns `invalid_argument` naming
the `schematic` field instead of `handler_error`; pass a file instead. A
schematic that is not valid UTF-8 or does not parse returns `malformed_file`
with the bounded parse reason instead of `handler_error`. A file that parses
but is not a `(kicad_sch ...)` document also returns `malformed_file` now;
before, it reached pin lookup (a board, for example, returned `stale_target`
with `outcome.source: "saved_file"`). For `malformed_file`, restore a good
copy of the sheet (for example from version control or a backup), or pass a
schematic file, and retry.

Each of these refusals keeps the `outcome` that `handler_error` carried here:
`status: "failed"`, `source: "preflight"`, `completed: 0` and a
`whole_request` retry. Nothing is written. Successful responses are
unchanged.
