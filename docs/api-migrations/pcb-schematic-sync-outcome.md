### `update_pcb_from_schematic` reports a shared outcome (minor release)

The bounded MCP response and optional full `output` report include the shared
`outcome`. The existing status, revision, coverage, diagnostics and change
fields remain available. A `ready` preview completes a planning step and does
not apply anything.

An apply with no changes left to send keeps legacy `status: "noop"`. If the
planner had to leave a change out, including when a footprint is locked,
its outcome is `failed`; use the diagnostic
to resolve the omission. A converged apply reports `complete`.

An acknowledged apply stays `status: "applied"`. Its outcome counts the commit,
the board verification, post-apply DRC when required, and publication when an
output path was requested. An unverified edit reports `uncertain`. Skipped
parts, observed differences, incomplete routing or DRC evidence, and missed
publication report `partial` when board reads finished. Use the existing diagnostics and
coverage to distinguish acknowledged work from checked effects; do not replay
an apply to recover a missing report. Inspect the live board, then use a fresh
preview to see remaining changes.

Applied coverage counts only verified edits. On an incomplete readback,
diagnostics identify unverified coverage and existing change lists still
show the plan. Footprint writes and deletions use the same footprint inventory.
Routing counts and via or zone verification also share their inventory. A
completed DRC counts even when the routing tally is unavailable. DRC uses
`null` for a missing category. A report without
project rules or a required category does not count as a completed check.

Live footprint and copper inventories check reply type, item identity, and
decoding. An inventory with undecodable or duplicate items fails instead of
silently leaving them out. An item without a KIID cannot be used as evidence
for an edit.

An unreadable planning reply that formerly surfaced as `ipc_outcome_unknown`
now returns `isError: true`, `status: "conflict"` and a failed outcome with
whole-request retry. No edits were sent, and the diagnostic describes the read
failure without asking the caller to reconcile a write. When capture is enabled,
these failures queue `handler_error` reports keyed by the scrubbed diagnostic.
A missing or unreadable IPC reply for the preservation snapshot now returns a reportable
error with `board_snapshot_unavailable`. If the reply carries malformed board
text, the reportable error keeps `footprint_children_not_carried` instead.
Failure to create the temporary netlist file also returns a `conflict`
without `error`; see its diagnostic.
If the target or transport fails during checked commit setup before any edits,
the sync may return a no-write `conflict` instead of the board gate's more
specific refusal. Sync does not fall back to editing the saved board.

A refusal when the recovery snapshot cannot be established before
`BeginCommit`, including a snapshot that is not one complete S-expression
with a `kicad_pcb` root, keeps `status: "conflict"`, the `preflight_conflict` diagnostic,
and `outcome.status: "failed"`. Its `error` has `kind: "plan_blocked"`,
`operation: "update_pcb_from_schematic"`, and `reasons` with the snapshot
diagnostic. No edits have been sent, so this refusal is not captured.
Other pre-batch IPC failures that return `status: "conflict"`, such as a
command-level `BeginCommit` rejection with a status other than `AS_BUSY` or
`AS_NOT_READY`, omit `error`; see `diagnostics` instead.
These `BeginCommit` rejections remain eligible for `handler_error` capture.

When an IPC failure leaves the commit uncertain, the `ipc_outcome_unknown`
response uses `error`, `recovery` and `outcome` rather than `status`, `coverage`
or `diagnostics`. Its plan revision, bounded footprint changes and copper
changes identify targets to inspect, not confirmed edits. `update_started` is `true`
once the checked begin reply lets the batch enter its edit operation. An
uncertain `BeginCommit` exchange, such as a reply with the wrong type, is
reportable when capture is enabled, even though
`update_started` is `false`. Command rejections and other uncertain failures
after a checked `BeginCommit` are also reportable. Capture does not establish
why the operation failed.
An item rejection with unconfirmed rollback is reportable as
`ipc_outcome_unknown`. A typed `ItemRejection` with an acknowledged drop
still returns `handler_error` and remains reportable.
`ipc_batch_recovered` is not captured. It reports `failed` when KiCad acknowledges a drop
and sends the same board snapshot text as before the batch, which was checked
to be one complete S-expression with a `kicad_pcb` root.
Review the live board and request a fresh plan before another apply.
