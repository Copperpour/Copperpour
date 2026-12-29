### `find_component` returns typed errors for refusals (minor release)

Issue #2086. Calling `find_component` with a `reference` no footprint carries (including
an empty `reference` when no footprint has one), a shared `reference` whose footprints
have no distinct KIIDs to choose by, or a `kiid` that KiCad lists on several footprints
returned `handler_error` and stored a pending issue report.

`find_component` now returns typed errors for these refusals without storing an issue
report. Message text and `recovery.mutation_outcome` `"none"` are unchanged:

- `invalid_argument` with `error.field` `"reference"`: a `reference` no footprint carries
  (including `""` when no footprint has an empty reference), or a shared `reference` whose
  footprints have no distinct KIIDs to choose by.
- `plan_blocked` with `error.operation` `"find_component"`: KiCad lists several footprints
  with the requested `kiid`.

Update callers that expected `handler_error` for these cases to handle `invalid_argument`
on `reference` and `plan_blocked` on `find_component`.

An empty `reference` still finds the one footprint that has an empty reference.
`ambiguous_target`, `stale_target`, `editor_unavailable`, `plan_blocked` for a busy or
not-ready KiCad, and reported `handler_error` for other failures (such as KiCad refusing
the read or a timeout) stay as before, as do arguments and success responses.
