### `run_erc` and DRC tools type missing CLI reports and output writes (patch release)

Issue #2112. These expected failures used to return a reportable `handler_error`
(including `run_erc` message fingerprint `2774231c8371f459` from `"ERC output file not
found"`). They now return a specific `error.kind` with the cause and recovery guidance,
and are not captured as issue reports:

| Tool | Cause | `error.kind` |
|---|---|---|
| `run_erc` | `kicad-cli` exited 0 without creating its temporary ERC report | `plan_blocked` (`operation: "run_erc"`) |
| `run_drc`, `get_drc_violations`, `list_drc_exclusions` (saved-file mode) | `kicad-cli` exited 0 without creating its temporary DRC report | `plan_blocked` (`operation: "saved_file_drc"`) |
| `list_net_lengths` | `kicad-cli` exited 0 without creating its temporary DRC report | `plan_blocked` (`operation: "list_net_lengths"`) |
| `run_erc` | Writing the optional `output` file failed because the path is unwritable, read-only, a directory, missing, held open, or invalid | `invalid_argument` (`field: "output"`) |
| `run_erc` | Parent directory metadata check returned permission denied | `invalid_argument` (`field: "output"`) |

When `kicad-cli` exits 0 without creating its temporary report, the `plan_blocked`
message names the configured `kicad_cli`, the temporary report path, and captured
`stdout`/`stderr`, and says no output was written. On Linux/macOS, point `TMPDIR` (on
Windows, `TMP`/`TEMP`) at a directory shared with and writable by `kicad-cli`, or
configure `kicad_cli` to a non-sandboxed KiCad 10 installation, then retry.

When `run_erc` fails to write the optional `output` file, choose a writable file path
(or close the program holding it open on Windows) and retry. For `run_drc` and
`get_drc_violations` with `sync_live_board: true`, a missing temporary DRC report after
saving the live board still returns `mutation_outcome_uncertain`. Non-`NotFound` failures
reading a temporary ERC or DRC report (for example invalid UTF-8) now report `"failed to
read temporary ERC/DRC report at <path>"` instead of claiming the file was not found,
and remain reportable `handler_error`. A missing report wrapped in a temporary-directory
cleanup error and non-path write errors (such as disk full) also remain reportable
`handler_error`.
