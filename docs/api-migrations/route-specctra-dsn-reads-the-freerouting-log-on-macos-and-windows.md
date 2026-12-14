### `route_specctra_dsn` reads Freerouting's log on macOS and Windows (patch release)

Without `FREEROUTING_LOG`, `route_specctra_dsn` looked for Freerouting's log
only where Freerouting writes it on Linux
(`$XDG_STATE_HOME/freerouting/logs/freerouting.log`, by default under
`~/.local/state`). On macOS and Windows it found nothing, so
`unrouted_connections` and `last_activity` were `null` and the routed board
was not checked for completeness, even when every connection was routed.

It now looks where Freerouting 2.5 and 2.6 write the log on each platform:
`~/Library/Logs/freerouting/freerouting.log` on macOS and
`%LOCALAPPDATA%\freerouting\logs\freerouting.log` on Windows. Linux is
unchanged, and `FREEROUTING_LOG` still takes precedence. The default is under
the account's home directory, where Freerouting writes it, even when
`COPPERPOUR_HOME` is set. On macOS and Windows a
routed board can now report a count, and a job that left connections unrouted
now reports `success: false`, as it already did on Linux. Callers that set
`FREEROUTING_LOG` only to work around this can drop it.
