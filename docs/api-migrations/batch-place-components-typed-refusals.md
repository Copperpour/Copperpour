### `batch_place_components` all-fail batches are typed refusals (patch release)

When every entry in a `batch_place_components` call was refused and at
least one entry failed for a reason other than an invalid argument — an
unresolvable symbol, a blocked reference check, a refused placement —
the call set `isError` with the per-entry reasons in `errors` and
`failures` but no structured top-level `error`, so observers and
bug-report capture read it as the generic `handler_error` (#1653). It
now returns `error.kind: "plan_blocked"` with
`operation: "batch_place_components"` and `reasons` holding the same
strings as `errors`, plus a `message`. Read `reasons` (or `errors`, or
the per-entry `failures` with their own `kind` fields), correct what the
entry's reason names, and retry. A batch whose every entry is refused as
an invalid argument still returns `error.kind: "invalid_argument"` on
`components`, unchanged. Nothing was written before and nothing is
written now. Partial success is unchanged: when at least one entry
places, the call is not an error and failed entries stay in `errors`.
