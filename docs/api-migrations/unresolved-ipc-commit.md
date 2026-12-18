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
explicitly refused the drop as busy. A failed connection before sending that
retry leaves it pending. A lost reply does not authorize another drop.

A successful new `BeginCommit` or a changed KiCad instance token establishes
that the old commit is no longer open. If the `BeginCommit` reply is lost or
lacks a usable token, the first token seen afterwards cannot prove a restart.
Neither a fresh commit nor a restart proves whether the old changes landed.
Copperpour never replays the original batch or tries to drop an uncertain publish.

Reads remain available for inspection. They can show unpublished edits.
If an edit used board data read while a commit was unresolved, the client
refuses it even after cleanup. This includes edits that appear unnecessary
only because the board shows the requested state or hides a target before
rollback. For example, `flip_component` cannot confirm the requested side
from such a read. `update_footprints_from_library` and
`repair_corrupted_footprints` still allow previews but cannot confirm an
empty plan on apply. Tools that read the board before committing cannot send
a fresh `BeginCommit` while a non-busy commit remains unresolved; start a
fresh tool call once the earlier commit is resolved (after busy-drop cleanup
or reconciling unsaved work and restarting KiCad). Embedders should use a
new IPC client.
