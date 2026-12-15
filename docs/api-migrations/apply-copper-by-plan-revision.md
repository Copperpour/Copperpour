### `apply_copper` applies a dry-run plan by its revision alone (minor release)

Issue #1018. An `apply_copper` call with `dry_run: false` and
`expected_plan_revision` may now omit both `tracks` and `vias`. It then takes
the plan of the dry run that returned that revision. The server process keeps
the plans of its last 8 dry runs. A kept plan for a different board path is
refused as `stale_target` before contacting KiCad. On the same board path,
the kept plan is checked as an inline plan is: it is resolved against the
live board (a net or layer the board no longer has is `invalid_argument` on
that item), and a revision mismatch is `stale_target`. Nothing is written in
either case. Commit, read-back and the response are unchanged.

If the server does not hold that plan (it restarted, 8 newer dry runs
replaced it, or the dry run went to another server process), the call is
refused as `invalid_argument` on `expected_plan_revision` before anything is
sent to KiCad. Send `tracks` and `vias` with the revision, or dry-run again.

Calls that send `tracks` or `vias` work as before. Before this change, an
apply without either was refused as an empty plan (`invalid_argument` on
`tracks`).
