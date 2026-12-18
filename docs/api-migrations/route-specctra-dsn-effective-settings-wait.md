### `route_specctra_dsn` waits for Freerouting's effective settings up to the overall timeout (patch release)

When the call sends job settings, it reads them back with Freerouting's
`get_effective_settings` before the job starts. Before the job starts, Freerouting reads
the whole board to answer it, and the answer was given 30 seconds, like every other
request: a board that took longer to read failed the call before any routing with
`call Freerouting MCP tool 'get_effective_settings': Freerouting MCP request 'tools/call'
timed out`. The answer is now waited for up to `overall_timeout_seconds`, which bounds
the whole run; if that is reached first, the call ends as it does at the limit with no
board held, `plan_blocked`. Other requests keep the 30-second wait. Callers need no
change.
