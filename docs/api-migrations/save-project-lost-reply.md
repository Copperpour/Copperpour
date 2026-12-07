### `save_project` checks the saved board when KiCad's reply is lost (minor release)

When KiCad's reply to the save did not arrive, `save_project` used to return a generic
`handler_error` even if KiCad had written the board. It now waits for the board to
accept requests (up to 60 s while KiCad reports it busy), then compares the saved file
with KiCad's snapshot of the open board. If they match, the call succeeds and its text
says the reply did not arrive. If they differ or cannot be compared, it returns
`mutation_outcome_uncertain` with `error.path` naming the board: compare the board in
KiCad with the file before saving again. Other failures are unchanged.
