### `route_specctra_dsn` keeps the board Freerouting has published when the overall timeout is reached (minor release)

A call that reached `overall_timeout_seconds` failed with `Freerouting MCP job exceeded
the overall timeout of N seconds` and kept no board, however far the routing had got. The
call now takes the board Freerouting has last published at every poll while the job runs,
and holds the latest. A job that ends before the limit is reported as before, `COMPLETED`
or `OPTIMIZATION_STOPPED`. If the limit is reached first, the call writes the last board
it took to `ses_output_path`, kills the job and answers `success: false`, `final_state`
`OVERALL_TIMEOUT`, with a `message` saying the call did not get the job's final output.

The board is the one Freerouting last published, which can be older than the router's
latest pass: when the router restores an earlier board (every fourth pass from the
eighth, or on a rejection under `strict_drc`), the published board stops advancing until
that pass loop ends. When a loop stops incomplete, Freerouting's fallback attempts (on by
default; `router_settings` `autorouter.fallback_strategies` set to `none` turns them
off) start again from the input board, so the last board taken can be an early board of
an attempt, worse than one taken before. `unrouted_connections` and `last_activity` come
from Freerouting's log when that board was taken, not from the board, and can differ from
it; they are `null` when the log cannot be read. `poll_count` is the poll that took the
board; `elapsed_seconds` is the time at the limit. The SES may be complete (the
optimizer was still running) or not, and neither field says which: inspect it. A job
that finishes during the last poll interval before the limit, or whose final download
the limit cuts off, is still answered as `OVERALL_TIMEOUT` with the board of an earlier
poll, if one was taken; if none was, the call fails as below.

A download that returns nothing (Freerouting has published no board yet) or fails never
fails the call: the board taken before stands, and the next poll tries again. If no board
was held at the limit, the call now returns `plan_blocked` instead of `handler_error`.
It names the limit and, when known, why the last download gave no board. No SES was
delivered. Check the diagnostics and retry with a new `ses_output_path`, increasing
`overall_timeout_seconds` if needed (up to 86400). A board held that cannot be moved
at the limit stays in `.copperpour-<uuid>.held.tmp.ses` beside `ses_output_path`, and
the error names it.

A child that exits, a job that ends `FAILED` or `TIMED_OUT`, ten missed polls and
a failed download at the `optimize_seconds` bound end the call as before, without
the board held; a download that never returns
makes the polls after it missed polls. The limit is reached at `overall_timeout_seconds`;
the call then waits up to three seconds for Freerouting to exit before it returns, as it
did for the error. `job_timeout_seconds` is unchanged: a job that reaches it ends
`TIMED_OUT` and Freerouting refuses its output.

A caller that read the timeout error as "no board" should check `success` and
`final_state`. On Freerouting 2.6 a board taken while the job still routes carries exit
stubs as protected wires, which `apply_specctra_ses` refuses (#1579); the SES is at
`ses_output_path` either way. To route again with a larger `overall_timeout_seconds`,
name a new `ses_output_path` or delete the existing SES and any `.freerouting.log` beside
it: a path that already exists is refused.
