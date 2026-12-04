### `connect_pins` reports the shared outcome envelope (minor release)

`connect_pins` adds `outcome` to results from the tool. Keep using `connected` and
`path` for a drawn route, `already_connected` with `x` and `y` for verified pin-tip
contact, and `error.kind` for errors. MCP argument validation still runs before the
tool and returns its existing error without an outcome.

- `complete`: The tool read back the saved replacement, or verified pin-tip contact
  on the original sheet and wrote nothing.
- `failed`: The tool wrote nothing. `source` is `preflight` if it could not
  read and parse the sheet. Correct the refusal and retry when appropriate.
- `uncertain`: The tool replaced the file, but could not verify the write. Reload
  the exact saved sheet. If the route is present, stop. Retry only after confirming
  that none of the route remains. If some segments remain, reconcile them before
  retrying.

An unverified replacement still reports `mutation_outcome_uncertain` and counts
as an error. It now also appears as `uncertain` in `get_recent_calls` and increments
the `uncertain` count for `connect_pins` in `server_stats`.
