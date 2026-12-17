### Live PCB writes wait for unresolved KiCad commits (patch release)

After an uncertain commit, Copperpour remembers the pending transaction across
tool calls in this process. This includes a publish or drop whose reply does
not decode as an `EndCommitResponse`. A later write on the same IPC endpoint
can now return `ipc_outcome_unknown` instead of joining the old commit or
reporting a generic failure. A missing or unreadable `BeginCommit` ID also
leaves the transaction uncertain. Unexpected malformed replies can still
produce a local issue report.

Inspect the live board and reconcile staged or applied changes before deciding
what to repeat. A new commit on the same board retries a drop only if KiCad
explicitly refused the drop as busy. Otherwise, a successful new `BeginCommit`
or a changed KiCad instance token establishes that the old commit is no longer
open. Neither proves whether the old changes landed. Copperpour never replays
the original batch or tries to drop an uncertain publish.

Reads remain available for inspection. They can show unpublished edits.
If a write used board data read while a busy drop was pending, the client
refuses it even after cleanup. Start a fresh tool call to read the board
again before preparing a new edit. Embedders should use a new IPC client.
