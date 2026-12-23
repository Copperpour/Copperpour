### `delete_component` types its refusals (minor release)

Issue #1779. `delete_component` returned `handler_error` for most failures. It now says
why the footprint was not deleted and whether the board changed:

| Cause | Before | Now |
|---|---|---|
| No footprint, or more than one, has `reference` | `handler_error` | `invalid_argument` (`error.field: "reference"`) |
| The board's footprints cannot be read in full before the delete | `handler_error` | `plan_blocked` |
| KiCad answers that it no longer holds the footprint (`IDS_NONEXISTENT`) | `handler_error` | `stale_target` |
| KiCad refuses the delete: `IDS_IMMUTABLE`, `IRS_DOCUMENT_NOT_FOUND`, `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED` or `AS_TOKEN_MISMATCH` | `handler_error` | `plan_blocked` |
| KiCad accepts the delete, but its reply does not say what happened to the footprint | `handler_error` | `ipc_outcome_unknown` |

`error.operation` is `delete_component` for these `plan_blocked` answers. For every row
but the last, `recovery.mutation_outcome` is `"none"`: correct the request or reload the
footprint list, then retry. After `ipc_outcome_unknown`, inspect the live board first.
None of these answers captures an issue report any more.

A busy or not-ready KiCad is unchanged: `plan_blocked` with `error.operation`
`live_board_request`. Callers that matched `handler_error` for a missing footprint
should match `invalid_argument`.
