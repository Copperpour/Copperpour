### `edit_component` returns typed errors for refusals (minor release)

Issue #2022. Calling `edit_component` with an empty `reference` and no `kiid` (which
failed with `"Footprint '' not found"`), or with a `reference` no footprint carries,
returned `handler_error` and captured an issue report. KiCad refusals also reported
`recovery.mutation_outcome` `"unknown"`.

`edit_component` now returns typed errors for these refusals with
`recovery.mutation_outcome` `"none"` and without capturing an issue report. Lookups with
no property to edit return the same refusals:

- `invalid_argument` with `error.field` `"reference"`: an empty `reference` without `kiid`
  (message: `"an empty reference names no footprint; pass kiid to name one that has no
  reference"`), a `reference` no footprint carries (unchanged text such as
  `"Footprint 'R99' not found"`), or a shared `reference` whose footprints have no
  distinct KIIDs to choose by. A shared `reference` with distinct KIIDs still returns
  `ambiguous_target`.
- `plan_blocked` with `error.operation` `"edit_component"`: KiCad's list of footprints
  cannot be read in full; the footprint has no KIID, or no editable reference or value
  field; the edit would erase data from a newer KiCad that Copperpour cannot read; or
  KiCad refuses a request with a status that explains it (`AS_BAD_REQUEST`,
  `AS_UNHANDLED`, `AS_UNIMPLEMENTED`, `AS_TOKEN_MISMATCH`, an item request status such as
  `IRS_DOCUMENT_NOT_FOUND`, or an item status such as `ISC_INVALID_DATA`). KiCad's refusal
  of the update itself returns `plan_blocked` only after a fresh read shows the footprint
  is unchanged.

Update callers that expected `handler_error` for these cases to handle `invalid_argument`
on `reference` and `plan_blocked` on `edit_component`. Pass `kiid` to name a footprint
that has no reference, and do not match `"Footprint '' not found"` for an empty
`reference`. Because `recovery.mutation_outcome` is `"none"`, nothing was applied, so
callers can fix the target or address KiCad's reason and retry.

An answer that explains nothing (`AS_TIMEOUT`, `ISC_UNKNOWN`) stays a reported
`handler_error`. `mutation_outcome_uncertain`, `ipc_outcome_unknown`, `stale_target`,
`ambiguous_target`, `editor_unavailable`, and `plan_blocked` for a busy or not-ready
KiCad stay as before, as do arguments, success responses, and all other tools.
