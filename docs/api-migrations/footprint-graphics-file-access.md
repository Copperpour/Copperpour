### `set_footprint_graphics` explains blocked file access (patch release)

If permissions or a Windows sharing violation prevent inspection of the footprint,
`set_footprint_graphics` now returns `file_not_found` instead of `handler_error`.
Check the message before creating a file. Failed inspection does not prove absence.

If those errors, a read-only filesystem, a full disk or a quota prevent replacement,
the tool returns `plan_blocked` instead of `handler_error`. The footprint was not
replaced. Follow the diagnostic and retry. For `mutation_outcome_uncertain`, inspect
the saved footprint first to avoid repeating an edit.
