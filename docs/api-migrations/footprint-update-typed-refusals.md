### Four more tools that move footprints type KiCad's refusal (minor release)

Issue #1922. When KiCad refused the live update of `move_component`, `rotate_component`,
`align_components` or `repeat_layout`, the answer was `handler_error` with
`recovery.mutation_outcome: "unknown"`, although nothing was applied. It is now
`plan_blocked` with `mutation_outcome: "none"`, as `set_component_placements` answers. The
refusals are `AS_BAD_REQUEST`, `AS_UNHANDLED`, `AS_UNIMPLEMENTED`, `AS_TOKEN_MISMATCH`, a
request status such as `IRS_DOCUMENT_NOT_FOUND`, and an item status such as
`ISC_IMMUTABLE` or `ISC_INVALID_DATA`.

Address KiCad's reason in `error.reasons`, then retry. No issue report is captured. The
message text is unchanged, except that `align_components` now words it as the other three
do: "KiCAD rejected the alignment over IPC: …. The board file was not modified …".

These stay `handler_error`: an answer that does not explain itself (`AS_TIMEOUT`,
`ISC_UNKNOWN`), a read KiCad refuses before the write, outside the copper check, a commit
it does not open, and routing copies or removals it refuses item by item in
`repeat_layout`. A refused read of the copper check is still `plan_blocked`. An
unconfirmed drop, and a refused read-back of the footprints, are still
`ipc_outcome_unknown`. A busy or not-ready KiCad is unchanged.
