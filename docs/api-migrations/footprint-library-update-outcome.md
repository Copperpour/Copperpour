### `update_footprints_from_library` reports a shared outcome (minor release)

`update_footprints_from_library` adds the shared `outcome` to the existing
preview, no-op, apply and preflight responses. Callers can still read `status`,
`plan_revision`, `coverage`, `changes`, `diagnostics` and `undo` where those
fields were already returned. The envelope counts one request for preview,
no-op or preflight; once an apply reaches the commit, it counts the planned
footprint replacements. A completed preview does not apply its plan.

An absent or invalid live footprint inventory returns `conflict` instead of
counting as an empty board. Datasheet and Description are compared on the
placed footprint, so a preview after a successful text reset can return `noop`.

A failure to confirm the IPC commit now returns `ipc_outcome_unknown` with
`outcome.status: "uncertain"`, instead of `preflight_conflict`. A commit
acknowledged by KiCad but not verified by readback still returns
`mutation_outcome_uncertain`. Both results include the `plan_revision`,
whether the update started and the commit was acknowledged, and
`unverified_footprints` with references and KIIDs to inspect. When readback
verifies only some replacements, `outcome.status` is `partial` and
`verified_footprints` lists the ones that held.
`commit_acknowledged: false` does not prove rollback,
and an unverified footprint may already contain the change. Inspect the live
board and run a fresh preview before applying any remaining changes.
