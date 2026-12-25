### `set_component_placements` types its refusals (minor release)

Issue #1882. On a live board, two failures of `set_component_placements` came back as
`handler_error` with `recovery.mutation_outcome: "unknown"`, so a caller could not tell
whether the batch was applied:

| Cause | Before | Now |
|---|---|---|
| KiCad refuses the batch and confirms dropping it: `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED`, `AS_TOKEN_MISMATCH`, `IRS_DOCUMENT_NOT_FOUND`, `IRS_FIELD_MASK_INVALID`, or an item status such as `ISC_IMMUTABLE` or `ISC_INVALID_DATA` | `handler_error` | `plan_blocked`, `mutation_outcome: "none"` |
| KiCad applies the batch, but reading it back fails | `handler_error` | `ipc_outcome_unknown` |

After `plan_blocked`, address KiCad's reason in `error.reasons`; the message text is
unchanged, and no issue report is captured. After `ipc_outcome_unknown`, inspect the live
board before retrying, because the footprints have probably moved. `repeat_layout` returns
the same `ipc_outcome_unknown` when its readback of the moved footprints fails.

An unconfirmed drop is `ipc_outcome_unknown`, as before. Before the batch is published,
a KiCad answer that does not explain itself (`AS_TIMEOUT`, `ISC_UNKNOWN`), and a read
KiCad refuses, stay `handler_error`. A busy or not-ready KiCad is unchanged:
`plan_blocked` before the batch is applied.
