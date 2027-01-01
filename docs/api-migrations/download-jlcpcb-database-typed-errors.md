### `download_jlcpcb_database` returns structured errors for expected failures (patch release)

Issue #2169. `download_jlcpcb_database` previously typed only missing user-path resolution
and propagated every filesystem, network, feed, archive, SQLite, and replacement failure
as a reportable `handler_error`. It now returns structured errors with actionable causes
and recovery steps, without capturing issue reports for expected refusals:

| Cause | `error.kind` |
|---|---|
| Invalid `output_path` shape (empty, NUL byte, trailing separator, `.`, `..`), directory or non-regular target, unwritable/blocked/missing parent directory, permission/read-only error during staging, or path fault during replace | `invalid_argument`, field `output_path` |
| Same path/directory faults when the path came from `jlcpcb_db_path` or the default path | `plan_blocked`, `operation: "download_jlcpcb_database"` |
| Feed request/network/timeout failure, non-2xx HTTP status, invalid manifest/ZIP/schema/empty feed, or disk full / quota exceeded during prepare, staging, SQLite build, or replace | `plan_blocked`, `operation: "download_jlcpcb_database"` |
| Without `force: true`, a file that appeared at the destination during the download, or a destination that is a broken link; with or without it, file in use / permission denied replacing an existing database (including Windows sharing/lock errors 32 and 33) | `conflict`, with the path in `paths` |
| Failed rollback after moving the previous database aside (only the backup file is preserved; the message names it and the folder to delete afterwards), failed backup cleanup after install, or failed post-install readback verification | `mutation_outcome_uncertain`, `operation: "download_jlcpcb_database"` |

Expected refusals preserve any existing catalog unchanged. For
`mutation_outcome_uncertain`, inspect the explicit `output_path` directly (or use
`get_jlcpcb_database_stats` for the configured/default catalog) before retrying with
`force: true`.

Without `force: true`, a file that appears at the destination while the catalog downloads
is now kept and the call returns `conflict`; it was overwritten before. A broken symbolic
link is refused the same way before the download. Retry with `force: true` to replace
either.

Existing directories are now refused even when `force` is `false` instead of returning
`status: "already_exists"`. Bare relative filenames such as `jlcpcb.db` now normalize
their parent directory to `.` before directory creation and in error diagnostics.

Unexpected failures (such as HTTP client initialization failures, non-disk-full SQLite
build errors, a generated catalog that fails validation, non-permission/non-disk-full
staging I/O errors, missing staged files on replace, task join failures, cancellation, or
unexpected OS errors such as symlink loops) remain reportable `handler_error` results.
Successful responses and the `already_exists` response for existing regular files are
unchanged. Callers that matched `handler_error` for these causes should branch on
`error.kind`.
