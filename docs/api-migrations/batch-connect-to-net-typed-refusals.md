### `batch_connect_to_net` failures are typed refusals (patch release)

When every pin in a `batch_connect_to_net` call failed, it set `isError`
with the per-pin reasons in `errors` but, unless a pin's label anchor was
blocked, no structured `error` — so observers and bug-report capture read
it as the generic `handler_error` (#1417). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_to_net"` and
`reasons` holding the same strings as `errors`, plus a `message`. For a
blocked anchor mixed with other failures, `reasons` now lists every pin's
reason; before, it listed only the blocked anchors. Read `reasons` (or
`errors`), correct the reference, pin number or stub obstacle it names,
and retry. Nothing was written before and nothing is written now.

A schematic that cannot be found now returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path
and retry. A directory given as the schematic now returns
`invalid_argument` naming the `schematic` field; pass a file instead. A
schematic that is not valid UTF-8, does not parse, or is not a
`(kicad_sch ...)` document now returns `malformed_file` with the bounded
parse reason instead of `handler_error`; restore a good copy of the sheet
(for example from version control or a backup), or pass a schematic file,
and retry. Partial success is unchanged: when at least one pin connects
the call is not an error and failed pins stay in `errors`. Successful
responses are unchanged.
