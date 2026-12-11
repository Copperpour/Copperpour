### `calls.jsonl` honors `COPPERPOUR_STATE_DIR` and rotates at 10 MiB (patch release)

The per-call JSONL log reported by `server_stats` (`log_path`) now honors
`COPPERPOUR_STATE_DIR`:

- When `COPPERPOUR_STATE_DIR` is set to an absolute path, the server writes to
  `<COPPERPOUR_STATE_DIR>/logs/calls.jsonl` instead of the platform user state
  directory (`~/.copperpour/logs/calls.jsonl`,
  `~/Library/Application Support/copperpour/logs/calls.jsonl`, or
  `%APPDATA%\copperpour\logs\calls.jsonl`).
- When `COPPERPOUR_STATE_DIR` is set to a relative path, file logging is disabled
  (`server_stats` omits `log_path` and startup logs a warning) rather than falling
  back to the user's home directory. Set `COPPERPOUR_STATE_DIR` to an absolute path
  or unset it to restore file logging.
- When appending a record would push `calls.jsonl` past 10 MiB, Copperpour rotates
  the file to `calls.jsonl.1` (replacing any prior backup) before writing the new
  record. Tool calls continue normally if rotation fails.

No changes are required for callers that do not set `COPPERPOUR_STATE_DIR`. Tools
or scripts that read `calls.jsonl` directly should check `server_stats.log_path`
and include `calls.jsonl.1` if they need records from before the latest rotation.
