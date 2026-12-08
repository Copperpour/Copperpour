### `update_footprints_from_library` refuses a busy KiCad after the board gate as `plan_blocked` (minor release)

KiCad 10.0.8 answers the request for its open board (`GetOpenDocuments`) even
while a modal dialog, an interactive tool or a zone fill holds the PCB Editor,
and refuses the footprint read (`GetItems`) that follows. When KiCad answers
`AS_BUSY` or `AS_NOT_READY` to a planning read, to `BeginCommit`, or to
`UpdateItems` or the publishing `EndCommit` when KiCad then acknowledges the
drop, `update_footprints_from_library` now returns an error (`isError: true`)
with `error.kind: "plan_blocked"`, `operation: "update_footprints_from_library"`,
`reasons` holding the diagnostic, and `recovery.mutation_outcome: "none"` with
`recovery.evidence.status` naming KiCad's status, as it already did when KiCad
answered so for its open board and as `update_pcb_from_schematic` does before
its update starts. It used to return `isError: false` with no `error`.

The response keeps `status: "conflict"`, the `preflight_conflict` diagnostic
and `outcome.status: "failed"` with whole-request retry, and it is not queued
as an issue report. KiCad kept no change. Let KiCad finish and run the request
again. Other refusals from these steps keep their current shape, and a commit
whose drop KiCad refuses or does not acknowledge stays `ipc_outcome_unknown`.
