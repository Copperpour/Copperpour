### Connect tool failures are typed refusals (patch release)

When every pair in a `batch_connect_pins` call failed, the call set
`isError` with the per-pair reasons in `errors` but no structured
`error`, so observers and bug-report capture read it as the generic
`handler_error` (#1459). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_pins"` and
`reasons` holding the same strings as `errors`, plus a `message`. Read
`reasons` (or `errors`), correct the reference or pin it names, and
retry. Nothing was written before and nothing is written now. Partial
success is unchanged: when at least one pair connects or was already
connected, the call is not an error and failed pairs stay in `errors`.

In `batch_connect_pins`, `connect_to_net`, `connect_passthrough` and
`add_schematic_connection`, a schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`) instead of
`handler_error`; check the path and retry. A directory given as the
schematic now returns `invalid_argument` naming the `schematic` field;
pass a file instead. A schematic that is not valid UTF-8, does not
parse, or is not a `(kicad_sch ...)` document now returns
`malformed_file` with the bounded parse reason instead of
`handler_error`; restore a good copy of the sheet (for example from
version control or a backup), or pass a schematic file, and retry.
Successful responses are unchanged.
